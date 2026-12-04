//! Unit and headless GPUI tests for the refactored Progress Board (`board/`).

use std::f32::consts::TAU;

use chrono::{Datelike, Local, TimeZone, Timelike, Utc};
use flowy_agent::{
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    LlmConfig, Model, Plan, ReceiptState, SessionRole, SessionTurnTracking,
    SessionTurnUsageIndex, WorkAccessMode,
};
use flowy_i18n::{I18n, Locale};
use flowy_ui::{MotionPolicy, ThemeMode, ThemeOptions, UiContext};
use gpui::{
    AppContext as _, Entity, IntoElement, ParentElement, Render, Rgba, Styled,
    TestAppContext, VisualTestContext, Window, div,
};
use gpui_kit::test::TestQueryExt;

use super::charts::{
    BarDatum, DonutSlice, InteractiveBarChart, InteractiveDonut, SparkPoint,
    compute_heatmap_layout, debug_bar_displayed_ratios,
    debug_donut_displayed_angles, sparkline_coords,
};
use super::context_report::{
    ContextCategoryKind, ContextReportLabels, DEFAULT_CONTEXT_WINDOW_TOKENS,
    context_pressure_color, estimate_child_work_context,
    estimate_router_context,
};
use super::global_view::{
    MULTI_TASK_DEFAULT_VISIBLE, format_checkin_local_hm,
    format_ledger_expire_time, format_ledger_local_time,
    ledger_reason_i18n_key, parse_cloud_timestamp_to_local,
};
use super::session_view::{AgentVisualState, sort_workers_by_urgency};
use super::state::{
    ActivityMetric, BoardGranularity, BoardModal, BoardScope, BoardState,
    ROUTER_AGENT_ID, SessionStatusFilter, TopologyViewMode,
    is_wide_board_layout, matches_session_status_filter,
};
use super::trace_panel::TraceFilter;
use crate::credits::{
    AutoCheckinState, BillingMode, CheckinDayEntry, ConsumptionDim,
    ConsumptionPoint, ConsumptionSeries, CreditsViewState, LedgerEntry,
    LedgerSnapshot, ModelCallEntry, ModelCallsSnapshot, RemoteLoadState,
    TurnCallEntry, TurnCreditsUsage, UsageBucketSummary, UsageByTypeSnapshot,
    UsageTypeSummary,
};
use crate::panel::{StudioConfig, StudioPanel, StudioSurface};
use crate::ports::{
    AgentActionKind, AgentContextStats, AgentLiveActivity, AgentPersonaRole,
    AgentStageTrack, BoardKpiSummary, BranchPhase, ChildWorkDelegation,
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
            latest_reported_context: None,
        },
        ..ChildWorkDelegation::default()
    }
}

#[test]
fn board_state_decouples_row_selection_from_action_drawer_and_resets_scroll() {
    let mut state = BoardState::default();
    assert_eq!(state.scope, BoardScope::Global);
    assert_eq!(state.scroll_reset_count, 0);
    assert!(state.active_modal.is_none());

    // Entering a session resets scroll and defaults selection to Router.
    state.enter_session("sess-1".into());
    assert_eq!(state.selected_session_id(), Some("sess-1"));
    assert_eq!(state.selected_agent_id, ROUTER_AGENT_ID);
    assert_eq!(state.scroll_reset_count, 1);

    // Clicking an agent row ONLY changes `selected_agent_id`; modal stays closed.
    state.select_agent("work-a".into());
    assert_eq!(state.selected_agent_id, "work-a");
    assert!(
        state.active_modal.is_none(),
        "row click must NEVER open a modal"
    );

    // Opening trace modal + transient flags and calling close_action_drawer clears them
    // while keeping selected_agent_id intact.
    state.open_agent_trace(
        "work-b".into(),
        "sess-1".into(),
        "Worker B".into(),
        AgentPersonaRole::Engineer,
    );
    state.override_ack_key = Some("ack-1".into());
    state.close_action_drawer();
    assert!(state.active_modal.is_none());
    assert!(state.override_ack_key.is_none());
    assert_eq!(state.selected_agent_id, "work-a");

    // Opening ContextDetail modal and calling close_action_drawer / enter_global clears it too.
    state.open_context_detail(
        "work-a".into(),
        "sess-1".into(),
        ContextCategoryKind::WorkSnapshots,
    );
    assert_eq!(
        state.active_modal.as_ref().map(BoardModal::scope),
        Some("board-context-detail")
    );
    state.enter_global();
    assert_eq!(state.scope, BoardScope::Global);
    assert!(state.active_modal.is_none());
    assert_eq!(state.selected_agent_id, ROUTER_AGENT_ID);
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

    assert!(matches_session_status_filter(
        &g_err,
        SessionStatusFilter::Attention
    ));
    assert!(matches_session_status_filter(
        &g_dec,
        SessionStatusFilter::Attention
    ));
    assert!(!matches_session_status_filter(
        &g_run,
        SessionStatusFilter::Attention
    ));
    assert!(matches_session_status_filter(
        &g_run,
        SessionStatusFilter::Running
    ));
    assert!(matches_session_status_filter(
        &g_done,
        SessionStatusFilter::Done
    ));
    // Archived sessions must never leak into any active filter tab.
    for filter in [
        SessionStatusFilter::All,
        SessionStatusFilter::Attention,
        SessionStatusFilter::Running,
        SessionStatusFilter::Done,
    ] {
        assert!(!matches_session_status_filter(&g_arch, filter));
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
        latest_reported_context: None,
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

                // Switch to Single-Session (Tree + Gantt + turn ledger)
                panel.update(vcx, |panel, cx| {
                    panel.board_state.enter_session("s-live".into());
                    panel.board_state.topology_view =
                        TopologyViewMode::OrchestrationTree;
                    panel.board_state.show_turn_ledger = true;
                    panel.board_state.toggle_turn_row("turn-1".into());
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
        cx.notify();

        (
            panel.t("board.action_override_arm"),
            panel.t("board.action_approve_release"),
            panel.t("chat.retry_delivery"),
            panel.t("board.reveal_folder"),
            panel.t("board.retry_dead_receipt"),
        )
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (arm_lbl, approve_lbl, retry_del_lbl, reveal_lbl, retry_rcpt_lbl) =
        labels;
    vcx.update(|window, _| {
        assert!(
            !window.find_all_by_label(&arm_lbl).is_empty(),
            "direct-turn intervention strip must expose Override Arm"
        );
        assert!(
            !window.find_all_by_label(&approve_lbl).is_empty(),
            "direct-turn intervention strip must expose Approve & Release"
        );
        assert!(
            !window.find_all_by_label(&retry_del_lbl).is_empty(),
            "direct-turn intervention strip must expose Retry Delivery"
        );
        assert!(
            window.find_all_by_label(&reveal_lbl).is_empty(),
            "intervention strip must NOT mount passive deliverable folder actions"
        );
        assert!(
            window
                .elements()
                .into_iter()
                .all(|el| el.label().is_none_or(|l| l != "查看文件" && l != "Open file")),
            "intervention strip must NOT mount View Artifact"
        );
    });

    // Switch to UNASSIGNED_QUEUE_SESSION_ID; intervention strip mounts Dead receipt retry
    panel.update(vcx, |panel, cx| {
        panel
            .board_state
            .enter_session(UNASSIGNED_QUEUE_SESSION_ID.to_owned());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _| {
        assert!(
            !window.find_all_by_label(&retry_rcpt_lbl).is_empty(),
            "UNASSIGNED_QUEUE_SESSION_ID intervention strip must expose Retry Dead Receipt"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

struct BoardModalHost {
    panel: Entity<StudioPanel>,
    sync_overlays: bool,
}

impl Render for BoardModalHost {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        if self.sync_overlays {
            let (ui, modal_scope) = {
                let panel = self.panel.read(cx);
                (
                    panel.ui.clone(),
                    panel
                        .active_board_modal_scope()
                        .map(gpui::SharedString::from),
                )
            };
            ui.overlays.update(cx, |host, cx| {
                host.begin_frame(window);
                host.set_modal_with_options(
                    modal_scope,
                    None,
                    true,
                    window,
                    cx,
                );
            });
        }
        let modal = self.panel.read(cx).board_modal_layer(&self.panel, cx);
        div()
            .size_full()
            .relative()
            .child(self.panel.clone())
            .children(modal)
    }
}

fn create_board_modal_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir()
        .join(format!("flowy-studio-board-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");
    root
}

fn build_board_modal_host(
    root: &std::path::Path,
    sync_overlays: bool,
    window: &mut Window,
    cx: &mut gpui::Context<'_, BoardModalHost>,
) -> BoardModalHost {
    let ui = UiContext::new(ThemeOptions::default(), false, cx);
    let root_panel = root.to_path_buf();
    let panel = cx.new(|cx| {
        StudioPanel::new(
            StudioConfig {
                product: "Flowy",
                i18n: I18n::embedded("Flowy"),
                model: Model::Standard,
                plan: Plan::Pro,
                model_info_version: String::new(),
                model_info_open: false,
                store_root: root_panel,
                drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                llm: LlmConfig::default(),
            },
            ui,
            window,
            cx,
        )
    });
    cx.observe(&panel, |_, _, cx| cx.notify()).detach();
    BoardModalHost {
        panel,
        sync_overlays,
    }
}

fn open_board_modal_host<'a>(
    cx: &'a mut TestAppContext,
    tag: &str,
) -> (
    Entity<BoardModalHost>,
    Entity<StudioPanel>,
    std::path::PathBuf,
    &'a mut VisualTestContext,
) {
    let root = create_board_modal_root(tag);
    let root_build = root.clone();
    let (host, vcx) = cx.add_window_view(move |window, cx| {
        build_board_modal_host(&root_build, false, window, cx)
    });
    let panel = host.read_with(vcx, |h, _| h.panel.clone());
    (host, panel, root, vcx)
}

fn open_sized_board_modal_host_with_overlays(
    cx: &TestAppContext,
    tag: &str,
    width: gpui::Pixels,
    height: gpui::Pixels,
    sync_overlays: bool,
) -> (
    Entity<BoardModalHost>,
    Entity<StudioPanel>,
    std::path::PathBuf,
    VisualTestContext,
) {
    let root = create_board_modal_root(tag);
    let root_build = root.clone();
    let mut window_slot = None;
    let mut host_slot = None;
    cx.update(|cx| {
        let slot = &mut host_slot;
        let bounds =
            gpui::Bounds::centered(None, gpui::size(width, height), cx);
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..gpui::WindowOptions::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| {
                        build_board_modal_host(
                            &root_build,
                            sync_overlays,
                            window,
                            cx,
                        )
                    });
                    *slot = Some(view.clone());
                    view
                },
            )
            .expect("open sized board modal host");
        window_slot = Some(handle);
    });
    let host = host_slot.expect("sized board modal host");
    let vcx = VisualTestContext::from_window(
        window_slot.expect("sized window handle").into(),
        cx,
    );
    let panel = host.read_with(&vcx, |h, _| h.panel.clone());
    (host, panel, root, vcx)
}

fn open_sized_board_modal_host(
    cx: &TestAppContext,
    tag: &str,
    width: gpui::Pixels,
    height: gpui::Pixels,
) -> (
    Entity<BoardModalHost>,
    Entity<StudioPanel>,
    std::path::PathBuf,
    VisualTestContext,
) {
    open_sized_board_modal_host_with_overlays(cx, tag, width, height, false)
}

fn open_tall_board_modal_host(
    cx: &TestAppContext,
    tag: &str,
) -> (
    Entity<BoardModalHost>,
    Entity<StudioPanel>,
    std::path::PathBuf,
    VisualTestContext,
) {
    open_sized_board_modal_host(cx, tag, gpui::px(1200.), gpui::px(1600.))
}

#[test]
fn cloud_timestamps_and_ledger_reason_keys_convert_to_local_and_localize() {
    let expected = Utc
        .with_ymd_and_hms(2026, 12, 3, 1, 25, 16)
        .single()
        .expect("valid utc timestamp")
        .with_timezone(&Local);

    for raw in [
        "2026-12-03T01:25:16.247496",
        "2026-12-03T01:25:16",
        "2026-12-03 01:25:16",
        "2026-12-03T01:25:16Z",
        "2026-12-03T09:25:16+08:00",
    ] {
        let parsed = parse_cloud_timestamp_to_local(raw)
            .expect("cloud timestamp should parse into local time");
        assert_eq!(parsed.timestamp(), expected.timestamp(), "raw={raw}");
        assert_eq!(
            (
                parsed.year(),
                parsed.month(),
                parsed.day(),
                parsed.hour(),
                parsed.minute(),
                parsed.second(),
            ),
            (
                expected.year(),
                expected.month(),
                expected.day(),
                expected.hour(),
                expected.minute(),
                expected.second(),
            ),
            "raw={raw}"
        );
    }
    assert!(parse_cloud_timestamp_to_local("").is_none());
    assert!(parse_cloud_timestamp_to_local("   ").is_none());
    assert!(parse_cloud_timestamp_to_local("not-a-timestamp").is_none());

    assert_eq!(
        format_checkin_local_hm("2026-12-03T01:25:16.247496"),
        expected.format("%H:%M").to_string()
    );
    assert_eq!(format_checkin_local_hm("09:15"), "09:15");
    assert_eq!(format_checkin_local_hm(""), "");
    // Hostile non-ASCII multi-byte boundary spanning byte slice 11..16.
    assert_eq!(
        format_checkin_local_hm("2026-12-03T1234中"),
        "2026-12-03T1234中"
    );

    assert_eq!(
        format_ledger_local_time("2026-12-03T01:25:16.247496", expected.year()),
        expected.format("%m-%d %H:%M").to_string()
    );
    assert_eq!(
        format_ledger_local_time("2026-12-03T01:25:16Z", expected.year() + 1),
        expected.format("%Y-%m-%d %H:%M").to_string()
    );
    assert_eq!(format_ledger_local_time("", expected.year()), "—");
    assert_eq!(
        format_ledger_local_time("2026-12-03", expected.year()),
        "2026-12-03"
    );

    assert_eq!(format_ledger_expire_time(None, expected.year()), "—");
    assert_eq!(format_ledger_expire_time(Some("  "), expected.year()), "—");
    assert_eq!(
        format_ledger_expire_time(Some("2026-12-31"), expected.year()),
        "2026-12-31"
    );
    assert_eq!(
        format_ledger_expire_time(
            Some("2026-12-03T01:25:16Z"),
            expected.year()
        ),
        expected.format("%m-%d %H:%M").to_string()
    );

    let known = [
        ("consume", "board.ledger_reason_consume_model"),
        (" Consume_Model ", "board.ledger_reason_consume_model"),
        ("daily_checkin", "board.ledger_reason_daily_checkin"),
        ("plan_grant", "board.ledger_reason_plan_grant"),
        ("pack_grant", "board.ledger_reason_pack_grant"),
        ("signup_grant", "board.ledger_reason_signup_grant"),
        ("invite_reward", "board.ledger_reason_invite_reward"),
        ("refund", "board.ledger_reason_refund"),
        ("expire", "board.ledger_reason_expire"),
        ("adjust", "board.ledger_reason_adjust"),
    ];
    for locale in [Locale::ZhCn, Locale::En] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        for (code, expected_key) in known {
            let key = ledger_reason_i18n_key(code).expect("known ledger code");
            assert_eq!(key, expected_key);
            let translated = i18n.t(key);
            assert!(
                !translated.starts_with("board."),
                "missing translation for {key} in {locale:?}"
            );
        }
    }
    assert!(ledger_reason_i18n_key("").is_none());
    assert!(ledger_reason_i18n_key("mystery_reason").is_none());
}

#[gpui::test]
fn global_board_collapse_expand_two_char_weekdays_and_singular_checkin(
    cx: &mut TestAppContext,
) {
    let (host, panel, root, vcx) =
        open_board_modal_host(cx, "global-collapse-checkin");

    let mut sessions = Vec::new();
    for idx in 1_u64..=7 {
        let mut g =
            make_session_group(&format!("multi-{idx}"), TestGroupState::Done);
        g.title = format!("MultiRowAlpha{idx}");
        g.updated_at = 1_760_000_000_000 + (8 - idx) * 1_000;
        sessions.push(g);
    }

    let (
        card_a11y_labels,
        expand_lbl,
        collapse_lbl,
        one_total_lbl,
        one_only_lbl,
        two_total_lbl,
    ) = panel.update(vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        let en_dows: Vec<String> = [
            "board.dow_mon",
            "board.dow_tue",
            "board.dow_wed",
            "board.dow_thu",
            "board.dow_fri",
            "board.dow_sat",
            "board.dow_sun",
        ]
        .iter()
        .map(|k| i18n.t(k))
        .collect();
        assert_eq!(en_dows, ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]);

        panel.sync_i18n(i18n, cx);
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_global();
        panel.board_snapshot.sessions = sessions;
        panel
            .board_credits
            .reset_for_mode(BillingMode::FlowyCloudJwt);
        panel.board_credits.balance = CreditsViewState::Ready {
            total: 10_000,
            free: Some(1_000),
            daily: Some(200),
        };
        panel.board_credits.total_checkin_days = Some(14);
        panel.board_credits.checkin_days =
            RemoteLoadState::Ready(vec![CheckinDayEntry {
                date: "2026-12-01".into(),
                day: 1,
                day_key: 20_261_201,
                check_in_at: Some("2026-12-03T01:25:16.247496".into()),
                granted_points: 200,
            }]);
        cx.notify();
        let card_labels: Vec<String> = (1..=7)
            .map(|idx| {
                panel.tf(
                    "board.card_a11y",
                    &[("title", &format!("MultiRowAlpha{idx}"))],
                )
            })
            .collect();
        (
            card_labels,
            panel.tf("board.tasks_expand_all", &[("count", "7")]),
            panel.t("board.tasks_collapse"),
            panel.tf("board.checkin_month_and_total_one", &[("total", "14")]),
            panel.t("board.checkin_month_only_one"),
            panel.tf(
                "board.checkin_month_and_total",
                &[("month", "2"), ("total", "14")],
            ),
        )
    });
    assert_eq!(one_total_lbl, "1 day this month | 14 total");
    assert_eq!(one_only_lbl, "1 day this month");
    assert_eq!(two_total_lbl, "2 days this month | 14 total");
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _cx| {
        assert_eq!(MULTI_TASK_DEFAULT_VISIBLE, 5);
        for (idx, row_lbl) in card_a11y_labels.iter().enumerate() {
            let hits = window.find_all_by_label(row_lbl);
            if idx < 5 {
                assert!(
                    !hits.is_empty(),
                    "row {} must be visible when collapsed ({row_lbl})",
                    idx + 1
                );
            } else {
                assert!(
                    hits.is_empty(),
                    "row {} must be hidden when collapsed ({row_lbl})",
                    idx + 1
                );
            }
        }
        assert!(!window.find_all_by_label(&expand_lbl).is_empty());
        assert!(window.find_all_by_label(&collapse_lbl).is_empty());
        assert!(
            !window.find_all_by_label(&one_total_lbl).is_empty(),
            "singular 1-day with total label must render: {one_total_lbl}"
        );
    });

    panel.update(vcx, |panel, cx| {
        panel.board_state.tasks_expanded = true;
        panel.board_credits.total_checkin_days = None;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _cx| {
        for (idx, row_lbl) in card_a11y_labels.iter().enumerate() {
            assert!(
                !window.find_all_by_label(row_lbl).is_empty(),
                "row {} must be visible when expanded ({row_lbl})",
                idx + 1
            );
        }
        assert!(!window.find_all_by_label(&collapse_lbl).is_empty());
        assert!(window.find_all_by_label(&expand_lbl).is_empty());
        assert!(
            !window.find_all_by_label(&one_only_lbl).is_empty(),
            "singular 1-day without total label must render: {one_only_lbl}"
        );
    });

    panel.update(vcx, |panel, cx| {
        panel.board_credits.total_checkin_days = Some(14);
        panel.board_credits.checkin_days = RemoteLoadState::Ready(vec![
            CheckinDayEntry {
                date: "2026-12-01".into(),
                day: 1,
                day_key: 20_261_201,
                check_in_at: Some("09:00".into()),
                granted_points: 200,
            },
            CheckinDayEntry {
                date: "2026-12-02".into(),
                day: 2,
                day_key: 20_261_202,
                check_in_at: Some("09:05".into()),
                granted_points: 200,
            },
        ]);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _cx| {
        assert!(!window.find_all_by_label(&two_total_lbl).is_empty());
    });

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn single_session_header_drawer_actions_and_modal_four_path_reset(
    cx: &mut TestAppContext,
) {
    let (host, panel, root, vcx) =
        open_board_modal_host(cx, "session-modal-reset");

    let (
        sid1,
        sid2,
        gran_day_lbl,
        gran_week_lbl,
        gran_month_lbl,
        open_chat_lbl,
        confirm_chat_lbl,
        copy_jsonl_lbl,
        trace_all_lbl,
        trace_warn_lbl,
        close_lbl,
    ) = panel.update(vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        let sid1 = panel.agent.create_session().expect("create sid1");
        let sid2 = panel.agent.create_session().expect("create sid2");
        panel.refresh_board_snapshot();
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;

        if let Some(group) = panel
            .board_snapshot
            .sessions
            .iter_mut()
            .find(|g| g.session_id == sid1)
        {
            group.title = "ModalTestSessionOne".into();
            group.assistant_summary = Some("ModalFullSummaryMarkerText".into());
            group.has_blocker = true;
            group.is_active = true;
            group.child_workers = vec![make_worker(
                "w-need",
                WorkAccessMode::ReadWrite,
                false,
                true,
                false,
                160,
            )];
            group.branches = vec![
                WorkBranchSummary {
                    id: "b-router-approve".into(),
                    owner_session_id: None,
                    skill_label: SkillLabel::Literal("lead-check".into()),
                    phase: BranchPhase::NeedsApproval {
                        report_id: String::new(),
                        artifact_path: "D:/tmp/lead.md".into(),
                        summary: "Confirm lead plan".into(),
                        issues: Vec::new(),
                        semantic_hint: None,
                        provenance_warnings: Vec::new(),
                    },
                    deliverable_name: "lead.md".into(),
                    deliverable_path: Some("D:/tmp/lead.md".into()),
                    format: DeliverableFormat::Markdown,
                    is_workspace_change: false,
                    progress_pct: 0.8,
                    detail: String::new(),
                    work_progress: None,
                },
                WorkBranchSummary {
                    id: "b-work-approve".into(),
                    owner_session_id: Some("w-need".into()),
                    skill_label: SkillLabel::Literal("worker-check".into()),
                    phase: BranchPhase::NeedsApproval {
                        report_id: String::new(),
                        artifact_path: "D:/tmp/worker.md".into(),
                        summary: "Confirm worker output".into(),
                        issues: Vec::new(),
                        semantic_hint: None,
                        provenance_warnings: Vec::new(),
                    },
                    deliverable_name: "worker.md".into(),
                    deliverable_path: Some("D:/tmp/worker.md".into()),
                    format: DeliverableFormat::Markdown,
                    is_workspace_change: false,
                    progress_pct: 0.8,
                    detail: String::new(),
                    work_progress: None,
                },
            ];
        }

        panel.enter_board_session(sid1.clone(), cx);
        cx.notify();
        (
            sid1,
            sid2,
            panel.t("board.gran_day"),
            panel.t("board.gran_week"),
            panel.t("board.gran_month"),
            panel.t("board.open_chat"),
            panel.t("board.action_confirm_in_chat"),
            panel.t("trace.copy_jsonl"),
            panel.tf("board.trace_filter_all_count", &[("count", "0")]),
            panel.tf("board.trace_filter_warn_count", &[("count", "0")]),
            panel.t("ui.close"),
        )
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Sticky header hides day/week/month and keeps only 1 Open chat;
    // on-demand intervention strip renders NeedsApproval fallback Review in chat.
    assert!(vcx.debug_bounds("board-agent-trace-modal").is_none());
    vcx.update(|window, _cx| {
        assert!(window.find_all_by_label(&gran_day_lbl).is_empty());
        assert!(window.find_all_by_label(&gran_week_lbl).is_empty());
        assert!(window.find_all_by_label(&gran_month_lbl).is_empty());
        assert_eq!(window.find_all_by_label(&open_chat_lbl).len(), 1);
        assert_eq!(window.find_all_by_label(&confirm_chat_lbl).len(), 2);
        assert!(window.find_all_by_label(&close_lbl).is_empty());
    });

    // Open AgentTrace modal, exercise hostile dismiss_overlay, and check controls + state.
    panel.update(vcx, |panel, cx| {
        panel.open_board_agent_trace(
            "w-need".into(),
            sid1.clone(),
            "WorkerTraceMarker".into(),
            AgentPersonaRole::Engineer,
            cx,
        );
        assert_eq!(panel.active_board_modal_scope(), Some("board-agent-trace"));
        assert!(!panel.dismiss_overlay("board-answer-summary", cx));
        assert!(!panel.dismiss_overlay("unknown-modal-scope", cx));
        assert_eq!(panel.active_board_modal_scope(), Some("board-agent-trace"));
        assert!(matches!(
            &panel.board_state.active_modal,
            Some(BoardModal::AgentTrace {
                agent_id,
                session_id,
                agent_title,
                role: AgentPersonaRole::Engineer,
            }) if agent_id == "w-need"
                && *session_id == sid1
                && agent_title == "WorkerTraceMarker"
        ));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("board-agent-trace-modal").is_some());
    vcx.update(|window, _cx| {
        assert!(!window.find_all_by_label(&close_lbl).is_empty());
        assert!(!window.find_all_by_label(&copy_jsonl_lbl).is_empty());
        assert!(!window.find_all_by_label(&trace_all_lbl).is_empty());
        assert!(!window.find_all_by_label(&trace_warn_lbl).is_empty());
    });

    // Path 1: positive dismiss_overlay & close_board_drawer clear modal.
    panel.update(vcx, |panel, cx| {
        assert!(panel.dismiss_overlay("board-agent-trace", cx));
        assert!(panel.active_board_modal_scope().is_none());
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("board-agent-trace-modal").is_none());
    vcx.update(|window, _cx| {
        assert!(window.find_all_by_label(&close_lbl).is_empty());
    });
    panel.update(vcx, |panel, cx| {
        panel.open_board_agent_trace(
            "w-need".into(),
            sid1.clone(),
            "WorkerTraceMarker".into(),
            AgentPersonaRole::Engineer,
            cx,
        );
        panel.close_board_drawer(cx);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Path 2: enter_board_global clears modal and switches scope.
    panel.update(vcx, |panel, cx| {
        panel.open_board_agent_trace(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            "Lead".into(),
            AgentPersonaRole::Lead,
            cx,
        );
        panel.enter_board_global(cx);
        assert_eq!(panel.board_state.scope, BoardScope::Global);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Path 3: enter_board_session clears modal when navigating sessions.
    panel.update(vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        panel.open_board_agent_trace(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            "Lead".into(),
            AgentPersonaRole::Lead,
            cx,
        );
        panel.enter_board_session(sid2.clone(), cx);
        assert_eq!(panel.board_state.scope, BoardScope::Session(sid2));
        assert!(panel.board_state.active_modal.is_none());
    });

    // Path 4: prepare_for_sign_out resets modal + expansion/drawer state.
    panel.update(vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        panel.board_state.tasks_expanded = true;
        panel.board_state.finished_works_expanded = true;
        panel.board_state.show_turn_ledger = true;
        panel.board_state.toggle_turn_row("turn-a".into());
        panel.open_board_agent_trace(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            "Lead".into(),
            AgentPersonaRole::Lead,
            cx,
        );
        panel.prepare_for_sign_out(
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: "flowy".into(),
                ..LlmConfig::default()
            },
            cx,
        );
        assert_eq!(panel.board_state.scope, BoardScope::Global);
        assert!(panel.board_state.active_modal.is_none());
        assert!(!panel.board_state.tasks_expanded);
        assert!(!panel.board_state.finished_works_expanded);
        assert!(!panel.board_state.show_turn_ledger);
        assert!(panel.board_state.expanded_turn_ids.is_empty());
    });

    // Stale modal & deleted-session reconciliation in refresh_board_snapshot.
    panel.update(vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        // Valid router trace modal must survive refresh_board_snapshot.
        panel.open_board_agent_trace(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            "Lead".into(),
            AgentPersonaRole::Lead,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(matches!(
            panel.board_state.active_modal,
            Some(BoardModal::AgentTrace { .. })
        ));

        // Stale AgentTrace targeting another session must close.
        panel.open_board_agent_trace(
            ROUTER_AGENT_ID.into(),
            "stale-sid".into(),
            "StaleSession".into(),
            AgentPersonaRole::Lead,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(panel.board_state.active_modal.is_none());

        // Stale AgentTrace targeting vanished child worker must close.
        panel.open_board_agent_trace(
            "stale-worker".into(),
            sid1,
            "Vanished".into(),
            AgentPersonaRole::Engineer,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(panel.board_state.active_modal.is_none());

        // Scoped deleted session falls back to Global and closes modal.
        panel.board_state.enter_session("missing-sid".into());
        panel.open_board_agent_trace(
            ROUTER_AGENT_ID.into(),
            "missing-sid".into(),
            "Missing".into(),
            AgentPersonaRole::Lead,
            cx,
        );
        panel.refresh_board_snapshot();
        assert_eq!(panel.board_state.scope, BoardScope::Global);
        assert!(panel.board_state.active_modal.is_none());
    });

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn context_detail_modal_opens_from_row_click_and_resets_across_all_paths(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "context-detail-modal");

    let (sid1, sid2, cat_snapshots_lbl, empty_lbl, close_lbl) =
        panel.update(&mut vcx, |panel, cx| {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(Locale::En);
            panel.sync_i18n(i18n, cx);
            let sid1 = panel.agent.create_session().expect("create sid1");
            let sid2 = panel.agent.create_session().expect("create sid2");
            panel.refresh_board_snapshot();
            panel.surface = StudioSurface::Board;
            panel.board_state.board_width_px = 1180.0;
            panel.enter_board_session(sid1.clone(), cx);
            cx.notify();
            (
                sid1,
                sid2,
                panel.t("board.ctx_cat_snapshots"),
                panel.t("board.ctx_category_empty"),
                panel.t("ui.close"),
            )
        });
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }

    assert!(vcx.debug_bounds("board-context-detail-modal").is_none());
    let cat_row =
        vcx.update(|window, _| window.find_by_label(&cat_snapshots_lbl));
    assert!(
        cat_row.visible(),
        "context report category row must be visible"
    );

    // Clicking the category row in Band 3 opens window-root ContextDetail modal.
    vcx.simulate_click(cat_row.bounds().center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    panel.read_with(&vcx, |panel, _| {
        assert_eq!(
            panel.active_board_modal_scope(),
            Some("board-context-detail")
        );
        assert!(matches!(
            &panel.board_state.active_modal,
            Some(BoardModal::ContextDetail {
                agent_id,
                session_id,
                focus_category: ContextCategoryKind::WorkSnapshots,
            }) if agent_id == ROUTER_AGENT_ID && *session_id == sid1
        ));
    });
    assert!(vcx.debug_bounds("board-context-detail-modal").is_some());
    vcx.update(|window, _| {
        assert!(!window.find_all_by_label(&close_lbl).is_empty());
        let raw_leaks: Vec<_> = window
            .elements()
            .into_iter()
            .filter(|el| {
                el.label().is_some_and(|l| {
                    l.contains("board.ctx_") || l.contains("a11y.scroll_board_")
                })
            })
            .collect();
        assert!(raw_leaks.is_empty(), "raw i18n keys leaked: {raw_leaks:?}");
    });
    let _ = empty_lbl;

    // Hostile & positive dismiss_overlay checks.
    panel.update(&mut vcx, |panel, cx| {
        assert!(!panel.dismiss_overlay("board-agent-trace", cx));
        assert!(!panel.dismiss_overlay("unknown-scope", cx));
        assert_eq!(
            panel.active_board_modal_scope(),
            Some("board-context-detail")
        );
        assert!(panel.dismiss_overlay("board-context-detail", cx));
        assert!(panel.active_board_modal_scope().is_none());
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("board-context-detail-modal").is_none());

    // Path 1: close_board_drawer clears ContextDetail modal.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.close_board_drawer(cx);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Path 2: enter_board_global clears ContextDetail modal and switches scope.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::ToolDefinitions,
            cx,
        );
        panel.enter_board_global(cx);
        assert_eq!(panel.board_state.scope, BoardScope::Global);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Path 3: enter_board_session clears ContextDetail modal when changing sessions.
    panel.update(&mut vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::SkillsMcp,
            cx,
        );
        panel.enter_board_session(sid2.clone(), cx);
        assert_eq!(panel.board_state.scope, BoardScope::Session(sid2));
        assert!(panel.board_state.active_modal.is_none());
    });

    // Path 4: prepare_for_sign_out resets ContextDetail modal and scope.
    panel.update(&mut vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::ConversationHistory,
            cx,
        );
        panel.prepare_for_sign_out(
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: "flowy".into(),
                ..LlmConfig::default()
            },
            cx,
        );
        assert_eq!(panel.board_state.scope, BoardScope::Global);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Stale ContextDetail & deleted-session reconciliation in refresh_board_snapshot.
    panel.update(&mut vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(matches!(
            panel.board_state.active_modal,
            Some(BoardModal::ContextDetail { .. })
        ));

        // Stale ContextDetail targeting another session must close.
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            "stale-sid".into(),
            ContextCategoryKind::SkillsMcp,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(panel.board_state.active_modal.is_none());

        // Stale ContextDetail targeting vanished child worker must close.
        panel.open_board_context_detail(
            "stale-worker".into(),
            sid1,
            ContextCategoryKind::WorkSnapshots,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(panel.board_state.active_modal.is_none());

        // Scoped deleted session falls back to Global and closes ContextDetail.
        panel.board_state.enter_session("missing-sid".into());
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            "missing-sid".into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.refresh_board_snapshot();
        assert_eq!(panel.board_state.scope, BoardScope::Global);
        assert!(panel.board_state.active_modal.is_none());
    });

    drop(panel);
    drop(host);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn direct_turn_parity_updated_at_sort_and_collapse_finished_preserves_selected(
    cx: &mut TestAppContext,
) {
    // Part A: running-first + updated_at desc tie-breaking within same state.
    let mut w_run_old = make_worker(
        "w-run-old",
        WorkAccessMode::ReadOnly,
        true,
        false,
        false,
        100,
    );
    w_run_old.updated_at = 100;
    let mut w_run_new = make_worker(
        "w-run-new",
        WorkAccessMode::ReadOnly,
        true,
        false,
        false,
        100,
    );
    w_run_new.updated_at = 500;
    let mut w_done_high_ts = make_worker(
        "w-done-high-ts",
        WorkAccessMode::ReadOnly,
        false,
        false,
        false,
        100,
    );
    w_done_high_ts.updated_at = 999;
    let workers = [w_done_high_ts, w_run_old, w_run_new];
    let sorted = sort_workers_by_urgency(&workers);
    let ordered_ids: Vec<&str> =
        sorted.iter().map(|w| w.session_id.as_str()).collect();
    assert_eq!(
        ordered_ids,
        vec!["w-run-new", "w-run-old", "w-done-high-ts"]
    );

    // Part B: 0-work Direct Turn personified Lead card parity.
    let (host, panel, root, vcx) =
        open_board_modal_host(cx, "direct-turn-collapse");
    let (
        direct_title_lbl,
        lead_name_lbl,
        no_works_lbl,
        view_trace_lbl,
        show_finished_lbl,
        hide_finished_lbl,
    ) = panel.update(vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        let mut direct =
            make_session_group("s-direct", TestGroupState::Running);
        direct.child_workers.clear();
        direct.router_activity = AgentLiveActivity {
            role: AgentPersonaRole::Lead,
            action: AgentActionKind::Thinking { duration_secs: 6 },
            stages: AgentStageTrack {
                received: true,
                thought: true,
                acted: false,
                has_verify_stage: false,
                verified_ok: false,
                verified_warn: false,
                delivered: false,
            },
            live_excerpt: Some("DirectTurnExcerptMarker".into()),
            tool_call_count: 0,
            provenance_warning_count: 0,
        };

        let mut w_active = make_worker(
            "w-active-1",
            WorkAccessMode::ReadOnly,
            true,
            false,
            false,
            120,
        );
        w_active.updated_at = 1_000;
        let mut workers = vec![w_active];
        for idx in 1_u64..=5 {
            let mut w = make_worker(
                &format!("w-done-{idx}"),
                WorkAccessMode::ReadOnly,
                false,
                false,
                false,
                120,
            );
            w.updated_at = (6 - idx) * 100;
            workers.push(w);
        }
        let mut collapse_group =
            make_session_group("s-collapse", TestGroupState::Running);
        collapse_group.child_workers = workers;

        panel.board_snapshot.sessions = vec![direct, collapse_group];
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_session("s-direct".into());
        panel.board_state.topology_view = TopologyViewMode::OrchestrationTree;
        cx.notify();

        (
            panel.t("board.router_direct_title"),
            panel.tf("board.lead_assistant_name", &[("product", "Flowy")]),
            panel.t("board.router_no_works"),
            panel.t("board.action_view_trace"),
            panel.tf("board.topo_show_finished", &[("count", "3")]),
            panel.t("board.topo_hide_finished"),
        )
    });
    assert_eq!(lead_name_lbl, "Flowy Lead");
    assert_eq!(no_works_lbl, "No child works dispatched");
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _cx| {
        assert!(!window.find_all_by_label(&direct_title_lbl).is_empty());
        assert!(!window.find_all_by_label(&view_trace_lbl).is_empty());
    });
    panel.update(vcx, |panel, _cx| {
        let excerpt = panel
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "s-direct")
            .and_then(|g| g.router_activity.live_excerpt.as_deref());
        assert_eq!(excerpt, Some("DirectTurnExcerptMarker"));
    });

    // Part C: collapse_finished_works never hides selected finished worker.
    panel.update(vcx, |panel, cx| {
        panel.board_state.enter_session("s-collapse".into());
        panel.board_state.topology_view = TopologyViewMode::OrchestrationTree;
        panel.board_state.selected_agent_id = "w-done-5".into();
        panel.board_state.finished_works_expanded = false;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (collapsed_selected_hits, collapsed_done3_hits) =
        vcx.update(|window, _cx| {
            assert!(!window.find_all_by_label("Worker w-active-1").is_empty());
            let selected_hits =
                window.find_all_by_label("Worker w-done-5").len();
            assert!(
                selected_hits > 0,
                "selected finished worker must remain visible when collapsed"
            );
            assert!(
                !window.find_all_by_label(&show_finished_lbl).is_empty(),
                "collapsed topology must render show-finished toggle: \
                 {show_finished_lbl}"
            );
            assert!(window.find_all_by_label(&hide_finished_lbl).is_empty());
            (
                selected_hits,
                window.find_all_by_label("Worker w-done-3").len(),
            )
        });

    panel.update(vcx, |panel, cx| {
        panel.board_state.finished_works_expanded = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _cx| {
        assert!(!window.find_all_by_label(&hide_finished_lbl).is_empty());
        assert!(window.find_all_by_label(&show_finished_lbl).is_empty());
        assert_eq!(
            window.find_all_by_label("Worker w-done-5").len(),
            collapsed_selected_hits,
            "selected worker visibility count must not wait on expansion"
        );
        assert!(
            window.find_all_by_label("Worker w-done-3").len()
                > collapsed_done3_hits,
            "unselected finished worker must gain topology node when expanded"
        );
    });

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn hover_soft_differs_from_card_and_canvas_and_documents_opacity_collision() {
    let min_channel_delta = 6.0_f32 / 255.0 - 1e-5;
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
        let soft = theme.soft();
        for (surface_name, surface) in
            [("card", theme.card()), ("canvas", theme.canvas())]
        {
            for (ch_name, a, b) in [
                ("r", soft.r, surface.r),
                ("g", soft.g, surface.g),
                ("b", soft.b, surface.b),
            ] {
                let diff = (a - b).abs();
                assert!(
                    diff >= min_channel_delta,
                    "dark={dark} soft vs {surface_name} channel {ch_name} delta \
                     {diff} below {min_channel_delta}"
                );
            }
        }
    }

    // Reverse verification: Dark `soft()` at 0.65 alpha over `canvas()` collides
    // with `card()` within <= 2/255 per RGB channel, proving why hover states
    // must use opaque `theme.soft()` + `control_border_hover()`.
    let dark_theme = flowy_ui::ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        true,
    );
    let blended = composite_over(
        Rgba {
            a: 0.65,
            ..dark_theme.soft()
        },
        dark_theme.canvas(),
    );
    let card = dark_theme.card();
    let max_collision = 2.0_f32 / 255.0;
    assert!((blended.r - card.r).abs() <= max_collision);
    assert!((blended.g - card.g).abs() <= max_collision);
    assert!((blended.b - card.b).abs() <= max_collision);
}

#[test]
fn context_report_progress_track_line_differs_from_canvas_and_soft() {
    let min_channel_delta = 8.0_f32 / 255.0 - 1e-5;
    let min_avg_delta = 9.0_f32 / 255.0 - 1e-5;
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
        let line = theme.line();
        for (surface_name, surface) in
            [("canvas", theme.canvas()), ("soft", theme.soft())]
        {
            let dr = (line.r - surface.r).abs();
            let dg = (line.g - surface.g).abs();
            let db = (line.b - surface.b).abs();
            for (ch_name, diff) in [("r", dr), ("g", dg), ("b", db)] {
                assert!(
                    diff >= min_channel_delta,
                    "dark={dark} line vs {surface_name} channel {ch_name} delta \
                     {diff} below {min_channel_delta}"
                );
            }
            let avg = (dr + dg + db) / 3.0;
            assert!(
                avg >= min_avg_delta,
                "dark={dark} line vs {surface_name} avg RGB delta {avg} below \
                 {min_avg_delta}"
            );
        }
    }
}

#[gpui::test]
fn intervention_strip_mounts_only_on_urgent_branches_with_zero_selection_jitter(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "intervention-strip");

    let (
        confirm_chat_lbl,
        retry_del_lbl,
        retry_rcpt_lbl,
        reveal_lbl,
        cat_system_lbl,
    ) = panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);

        // 1. Calm completed session WITH deliverables on both branch and worker.
        let mut calm = make_session_group("s-calm", TestGroupState::Done);
        calm.has_blocker = false;
        calm.has_error = false;
        calm.is_running = false;
        calm.branches = vec![WorkBranchSummary {
            id: "b-calm-done".into(),
            owner_session_id: None,
            skill_label: SkillLabel::Literal("summary".into()),
            phase: BranchPhase::Delivered {
                override_used: false,
                hash_short: "abc123".into(),
                provenance_warnings: Vec::new(),
            },
            deliverable_name: "lead-old.md".into(),
            deliverable_path: Some("D:/tmp/lead-old.md".into()),
            format: DeliverableFormat::Markdown,
            is_workspace_change: false,
            progress_pct: 1.0,
            detail: String::new(),
            work_progress: None,
        }];
        let mut calm_worker = make_worker(
            "w-calm-done",
            WorkAccessMode::ReadOnly,
            false,
            false,
            false,
            120,
        );
        calm_worker.primary_deliverable_path =
            Some("D:/tmp/work-old.md".into());
        calm.child_workers = vec![calm_worker];

        // 2. Errored session/worker WITH old deliverable, but NO DeliveryFailed/Dead/NeedsApproval.
        let mut err_old =
            make_session_group("s-err-old", TestGroupState::Error);
        err_old.has_blocker = false;
        err_old.has_error = true;
        err_old.is_running = false;
        err_old.branches = vec![WorkBranchSummary {
            id: "b-stale-old".into(),
            owner_session_id: Some("w-err-old".into()),
            skill_label: SkillLabel::Literal("report".into()),
            phase: BranchPhase::Delivered {
                override_used: false,
                hash_short: "abc123".into(),
                provenance_warnings: Vec::new(),
            },
            deliverable_name: "stale-report.pdf".into(),
            deliverable_path: Some("D:/tmp/stale-report.pdf".into()),
            format: DeliverableFormat::Pdf,
            is_workspace_change: false,
            progress_pct: 1.0,
            detail: String::new(),
            work_progress: None,
        }];
        let mut err_worker = make_worker(
            "w-err-old",
            WorkAccessMode::ReadWrite,
            false,
            false,
            true,
            140,
        );
        err_worker.primary_deliverable_path =
            Some("D:/tmp/stale-report.pdf".into());
        err_old.child_workers = vec![err_worker];

        // 3. Genuine NeedsApproval branch.
        let mut actionable =
            make_session_group("s-approval", TestGroupState::Decision);
        actionable.has_blocker = true;
        actionable.branches = vec![WorkBranchSummary {
            id: "b-approve-need".into(),
            owner_session_id: None,
            skill_label: SkillLabel::Literal("verify".into()),
            phase: BranchPhase::NeedsApproval {
                report_id: String::new(),
                artifact_path: "D:/tmp/review.md".into(),
                summary: "Confirm action".into(),
                issues: Vec::new(),
                semantic_hint: None,
                provenance_warnings: Vec::new(),
            },
            deliverable_name: "review.md".into(),
            deliverable_path: Some("D:/tmp/review.md".into()),
            format: DeliverableFormat::Markdown,
            is_workspace_change: false,
            progress_pct: 0.9,
            detail: String::new(),
            work_progress: None,
        }];

        // 4. Genuine DeliveryFailed branch.
        let mut delivery_fail =
            make_session_group("s-delivery-fail", TestGroupState::Error);
        delivery_fail.has_error = true;
        delivery_fail.branches = vec![WorkBranchSummary {
            id: "b-del-fail".into(),
            owner_session_id: None,
            skill_label: SkillLabel::Literal("deliver".into()),
            phase: BranchPhase::DeliveryFailed,
            deliverable_name: String::new(),
            deliverable_path: None,
            format: DeliverableFormat::Other,
            is_workspace_change: false,
            progress_pct: 1.0,
            detail: "Delivery failed".into(),
            work_progress: None,
        }];

        // 5. Genuine Dead receipt branch.
        let mut dead_rcpt = make_session_group("s-dead", TestGroupState::Error);
        dead_rcpt.has_error = true;
        dead_rcpt.branches = vec![WorkBranchSummary {
            id: "b-dead".into(),
            owner_session_id: None,
            skill_label: SkillLabel::Literal("queue".into()),
            phase: BranchPhase::Queued {
                receipt_id: "rcpt-dead-99".into(),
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

        panel.board_snapshot.sessions =
            vec![calm, err_old, actionable, delivery_fail, dead_rcpt];
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_session("s-calm".into());
        cx.notify();
        (
            panel.t("board.action_confirm_in_chat"),
            panel.t("chat.retry_delivery"),
            panel.t("board.retry_dead_receipt"),
            panel.t("board.reveal_folder"),
            panel.t("board.ctx_cat_system"),
        )
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let assert_no_strip_or_passive_artifacts =
        |window: &Window, ctx_tag: &str| {
            assert!(
                window.find_all_by_label(&confirm_chat_lbl).is_empty(),
                "{ctx_tag}: must NOT render approval actions"
            );
            assert!(
                window.find_all_by_label(&retry_del_lbl).is_empty(),
                "{ctx_tag}: must NOT render retry delivery actions"
            );
            assert!(
                window.find_all_by_label(&retry_rcpt_lbl).is_empty(),
                "{ctx_tag}: must NOT render dead receipt actions"
            );
            assert!(
                window.find_all_by_label(&reveal_lbl).is_empty(),
                "{ctx_tag}: must NOT render passive reveal-folder actions"
            );
            assert!(
                window.elements().into_iter().all(|el| el
                    .label()
                    .is_none_or(|l| l != "查看文件" && l != "Open file")),
                "{ctx_tag}: must NOT render View Artifact"
            );
        };

    let y_calm_router = vcx.update(|window, _cx| {
        assert_no_strip_or_passive_artifacts(window, "s-calm router");
        f32::from(window.find_by_label(&cat_system_lbl).bounds().origin.y)
    });

    // Switching selection onto child worker WITH deliverable must NOT mount strip or shift layout.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.select_agent("w-calm-done".into());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert_no_strip_or_passive_artifacts(
            window,
            "s-calm selected deliverable worker",
        );
        let y_calm_worker =
            f32::from(window.find_by_label(&cat_system_lbl).bounds().origin.y);
        assert!(
            (y_calm_worker - y_calm_router).abs() < 0.01,
            "switching selected node with deliverable caused vertical jitter: {y_calm_router} -> {y_calm_worker}"
        );
    });

    // Hostile check: worker.has_error=true + old deliverable (without DeliveryFailed/Dead)
    // must NOT mount urgent intervention strip or passive deliverable buttons.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.enter_session("s-err-old".into());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let y_err_router = vcx.update(|window, _cx| {
        assert_no_strip_or_passive_artifacts(window, "s-err-old router");
        f32::from(window.find_by_label(&cat_system_lbl).bounds().origin.y)
    });
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.select_agent("w-err-old".into());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert_no_strip_or_passive_artifacts(window, "s-err-old errored worker");
        let y_err_worker =
            f32::from(window.find_by_label(&cat_system_lbl).bounds().origin.y);
        assert!(
            (y_err_worker - y_err_router).abs() < 0.01,
            "selecting errored worker with old deliverable caused vertical jitter: {y_err_router} -> {y_err_worker}"
        );
    });

    // Positive urgent branches: NeedsApproval, DeliveryFailed, ReceiptState::Dead.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.enter_session("s-approval".into());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert!(
            !window.find_all_by_label(&confirm_chat_lbl).is_empty(),
            "NeedsApproval must mount intervention strip action"
        );
        assert!(window.find_all_by_label(&reveal_lbl).is_empty());
    });

    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.enter_session("s-delivery-fail".into());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert!(
            !window.find_all_by_label(&retry_del_lbl).is_empty(),
            "DeliveryFailed must mount Retry Delivery action"
        );
    });

    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.enter_session("s-dead".into());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, _cx| {
        assert!(
            !window.find_all_by_label(&retry_rcpt_lbl).is_empty(),
            "ReceiptState::Dead must mount Retry Dead Receipt action"
        );
    });

    drop(panel);
    drop(host);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn global_sticky_header_omits_redundant_credits_pill_and_keeps_granularity_and_new_task(
    cx: &mut TestAppContext,
) {
    let (host, panel, root, vcx) =
        open_board_modal_host(cx, "global-header-clean");

    for locale in [Locale::ZhCn, Locale::En] {
        let (day_lbl, week_lbl, month_lbl, new_task_lbl) =
            panel.update(vcx, |panel, cx| {
                let mut i18n = I18n::embedded("Flowy");
                i18n.set_locale(locale);
                panel.sync_i18n(i18n, cx);
                panel.surface = StudioSurface::Board;
                panel.board_state.board_width_px = 1180.0;
                panel.board_state.enter_global();
                panel
                    .board_credits
                    .reset_for_mode(BillingMode::FlowyCloudJwt);
                panel.board_credits.balance = CreditsViewState::Ready {
                    total: 42_000,
                    free: Some(1_000),
                    daily: Some(200),
                };
                cx.notify();
                (
                    panel.t("board.gran_day"),
                    panel.t("board.gran_week"),
                    panel.t("board.gran_month"),
                    panel.t("dock.new_task"),
                )
            });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        vcx.update(|window, _cx| {
            let day = window.find_by_label(&day_lbl);
            let week = window.find_by_label(&week_lbl);
            let month = window.find_by_label(&month_lbl);
            let new_task = window.find_by_label(&new_task_lbl);
            assert!(day.visible());
            assert!(week.visible());
            assert!(month.visible());
            assert!(new_task.visible());

            // `day` sits inside `track` (p(2px) + border_1() = 3px top & bottom),
            // so `day.height + 6px == track.height == new_task.height` and centers align.
            let day_track_h = f32::from(day.bounds().size.height) + 6.0;
            let new_task_h = f32::from(new_task.bounds().size.height);
            assert!(
                (day_track_h - new_task_h).abs() < 0.5,
                "segmented track height ({day_track_h}) != Small new_task height ({new_task_h}) ({locale:?})"
            );
            let day_center_y = f32::from(day.bounds().center().y);
            let new_task_center_y = f32::from(new_task.bounds().center().y);
            assert!(
                (day_center_y - new_task_center_y).abs() < 0.5,
                "board-gran-day center y ({day_center_y}) != new_task center y ({new_task_center_y}) ({locale:?})"
            );

            let month_right = month.bounds().origin.x + month.bounds().size.width;
            let gap_px = f32::from(new_task.bounds().origin.x - month_right);
            assert!(
                (0.0..=24.0).contains(&gap_px),
                "unexpected header widget between granularity switcher and new_task ({locale:?}): gap={gap_px}"
            );

            let redundant_credits: Vec<_> = window
                .elements()
                .into_iter()
                .filter(|el| {
                    el.label().is_some_and(|l| {
                        l.contains("可用积分")
                            || l.contains("Available credits")
                            || l.contains("42,000")
                    })
                })
                .collect();
            assert!(
                redundant_credits.is_empty(),
                "sticky header must omit redundant credits pill ({locale:?}): {redundant_credits:?}"
            );
        });
    }

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn context_report_header_stays_two_rows_with_zero_height_jitter_on_long_work_title(
    cx: &TestAppContext,
) {
    for (tag_suffix, win_w, win_h, board_w) in [
        ("wide-narrow", 960.0_f32, 1600.0_f32, 960.0_f32),
        ("stacked-420", 420.0_f32, 2200.0_f32, 420.0_f32),
    ] {
        let (host, panel, root, mut vcx) = open_sized_board_modal_host(
            cx,
            &format!("ctx-header-two-rows-{tag_suffix}"),
            gpui::px(win_w),
            gpui::px(win_h),
        );

        for (locale, long_title) in [
            (
                Locale::ZhCn,
                "超长四十余字子任务工作节点标题用于验证固定两行头部绝不换行触发卡片高度跳动示例",
            ),
            (
                Locale::En,
                "UltraLongFortyPlusCharacterChildWorkTitleToVerifyFixedTwoRowHeaderZeroHeightJitter",
            ),
        ] {
            let (
                cat_system_lbl,
                scope_picker_lbl,
                back_global_lbl,
                open_chat_lbl,
                expected_small_h,
            ) = panel.update(&mut vcx, |panel, cx| {
                let mut i18n = I18n::embedded("Flowy");
                i18n.set_locale(locale);
                panel.sync_i18n(i18n, cx);

                let mut group =
                    make_session_group("s-long-ctx", TestGroupState::Running);
                let mut long_worker = make_worker(
                    "w-long",
                    WorkAccessMode::ReadWrite,
                    true,
                    false,
                    false,
                    220,
                );
                long_worker.title = long_title.to_owned();
                group.child_workers = vec![long_worker];

                panel.board_snapshot.sessions = vec![group];
                panel.surface = StudioSurface::Board;
                panel.board_state.board_width_px = board_w;
                panel.board_state.enter_session("s-long-ctx".into());
                panel.board_state.select_agent(ROUTER_AGENT_ID.into());
                cx.notify();
                (
                    panel.t("board.ctx_cat_system"),
                    panel.t("board.scope_picker_a11y"),
                    panel.t("board.back_to_global"),
                    panel.t("board.open_chat"),
                    f32::from(
                        panel
                            .theme
                            .control_height(flowy_ui::ControlSize::Small),
                    ),
                )
            });
            vcx.update(|window, cx| window.draw(cx).clear(cx));

            let row_before = vcx.update(|window, _| {
                for lbl in [&scope_picker_lbl, &back_global_lbl, &open_chat_lbl]
                {
                    let h =
                        f32::from(window.find_by_label(lbl).bounds().size.height);
                    assert!(
                        (h - expected_small_h).abs() < 0.5,
                        "sticky header control {lbl:?} height {h} != Small {expected_small_h} ({tag_suffix}, {locale:?})"
                    );
                }
                f32::from(
                    window.find_by_label(&cat_system_lbl).bounds().origin.y,
                )
            });
            let card_before = vcx
                .debug_bounds("board-context-report-card")
                .expect("board-context-report-card bounds");
            let body_before = vcx
                .debug_bounds("board-context-report-body")
                .expect("board-context-report-body bounds");

            panel.update(&mut vcx, |panel, cx| {
                panel.board_state.select_agent("w-long".into());
                cx.notify();
            });
            vcx.update(|window, cx| window.draw(cx).clear(cx));

            let card_after = vcx
                .debug_bounds("board-context-report-card")
                .expect("board-context-report-card bounds after switch");
            let body_after = vcx
                .debug_bounds("board-context-report-body")
                .expect("board-context-report-body bounds after switch");
            let row_after = vcx.update(|window, _| {
                f32::from(
                    window.find_by_label(&cat_system_lbl).bounds().origin.y,
                )
            });

            let card_h_before = f32::from(card_before.size.height);
            let card_h_after = f32::from(card_after.size.height);
            let body_y_before = f32::from(body_before.origin.y);
            let body_y_after = f32::from(body_after.origin.y);
            assert!(card_h_after > 0.0);
            assert!(body_y_after > f32::from(card_after.origin.y));
            assert!(
                (card_h_after - card_h_before).abs() < 0.01,
                "context report card height jumped on long work title ({tag_suffix}, {locale:?}): {card_h_before} -> {card_h_after}"
            );
            assert!(
                (body_y_after - body_y_before).abs() < 0.01,
                "context report donut/list body shifted vertically ({tag_suffix}, {locale:?}): {body_y_before} -> {body_y_after}"
            );
            assert!(
                (row_after - row_before).abs() < 0.01,
                "context report category row shifted vertically ({tag_suffix}, {locale:?}): {row_before} -> {row_after}"
            );
        }

        drop(panel);
        drop(host);
        drop(vcx);
        let _ = std::fs::remove_dir_all(root);
    }
}

fn settle_board_frames(vcx: &mut VisualTestContext, max_steps: usize) -> bool {
    for _ in 0..max_steps {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(24));
        let cb = vcx.update(Window::simulate_next_frame);
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        if cb == 0 {
            return true;
        }
    }
    false
}

fn drain_board_startup(vcx: &VisualTestContext) {
    vcx.run_until_parked();
    for _ in 0..3 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(25));
        vcx.run_until_parked();
    }
}

#[gpui::test]
fn board_state_view_and_agent_epochs_gate_on_real_switches_and_reset_cleanly(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "epochs-and-refresh");

    let (sid1, sid2) = panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        let sid1 = panel.agent.create_session().expect("create sid1");
        let sid2 = panel.agent.create_session().expect("create sid2");
        panel.refresh_board_snapshot();
        if let Some(g) = panel
            .board_snapshot
            .sessions
            .iter_mut()
            .find(|g| g.session_id == sid1)
        {
            g.child_workers = vec![make_worker(
                "w-epoch",
                WorkAccessMode::ReadWrite,
                false,
                false,
                false,
                1_200,
            )];
        }
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        assert_eq!(panel.board_state.view_transition_epoch, 0);
        assert_eq!(panel.board_state.agent_switch_epoch, 0);

        // Idempotent Global re-entry & snapshot refresh keep epochs at 0.
        panel.enter_board_global(cx);
        panel.refresh_board_snapshot();
        assert_eq!(panel.board_state.view_transition_epoch, 0);
        assert_eq!(panel.board_state.agent_switch_epoch, 0);
        (sid1, sid2)
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        settle_board_frames(&mut vcx, 16),
        "initial Global layout/scrollbar mount must settle"
    );
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);

    // Global -> Session 1 increments view_transition_epoch with dir +1.0.
    panel.update(&mut vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        assert_eq!(panel.board_state.view_transition_epoch, 1);
        assert!((panel.board_state.view_transition_dir - 1.0).abs() < 1e-4);
        assert_eq!(panel.board_state.agent_switch_epoch, 0);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        settle_board_frames(&mut vcx, 60),
        "view transition Global -> Session must settle"
    );

    // Idempotent re-entry + snapshot refresh produce ZERO spurious transitions.
    panel.update(&mut vcx, |panel, cx| {
        let prev_epoch = panel.board_state.view_transition_epoch;
        panel.enter_board_session(sid1.clone(), cx);
        panel.refresh_board_snapshot();
        assert_eq!(panel.board_state.view_transition_epoch, prev_epoch);
        assert_eq!(panel.board_state.agent_switch_epoch, 0);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        vcx.update(Window::simulate_next_frame),
        0,
        "snapshot refresh without scope change must schedule 0 motion frames"
    );

    // Switching agent increments agent_switch_epoch ONLY when agent changes.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.select_agent("w-epoch".into());
        assert_eq!(panel.board_state.agent_switch_epoch, 1);
        panel.board_state.select_agent("w-epoch".into());
        assert_eq!(panel.board_state.agent_switch_epoch, 1);
        // Vanished worker in snapshot fallback transitions cleanly back to Router.
        panel.refresh_board_snapshot();
        assert_eq!(panel.board_state.selected_agent_id, ROUTER_AGENT_ID);
        assert_eq!(panel.board_state.agent_switch_epoch, 2);
        // Subsequent snapshot refresh without agent change keeps epoch unchanged.
        panel.refresh_board_snapshot();
        assert_eq!(panel.board_state.agent_switch_epoch, 2);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    // Session 1 -> Session 2 bumps view_transition_epoch with dir +1.0 and resets agent_switch_epoch.
    panel.update(&mut vcx, |panel, cx| {
        let prev = panel.board_state.view_transition_epoch;
        panel.enter_board_session(sid2, cx);
        assert_eq!(panel.board_state.view_transition_epoch, prev + 1);
        assert!((panel.board_state.view_transition_dir - 1.0).abs() < 1e-4);
        assert_eq!(panel.board_state.agent_switch_epoch, 0);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    // Session -> Global bumps view_transition_epoch with dir -1.0.
    panel.update(&mut vcx, |panel, cx| {
        let prev = panel.board_state.view_transition_epoch;
        panel.enter_board_global(cx);
        assert_eq!(panel.board_state.view_transition_epoch, prev + 1);
        assert!((panel.board_state.view_transition_dir + 1.0).abs() < 1e-4);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    // close_board_drawer keeps the visible board's view transition epoch (it
    // keys the body animation, so a modal close must not rebuild keyed state)
    // and clears the agent switch epoch; prepare_for_sign_out resets both.
    panel.update(&mut vcx, |panel, cx| {
        panel.enter_board_session(sid1.clone(), cx);
        panel.board_state.select_agent("w-epoch".into());
        panel.open_board_context_detail(
            "w-epoch".into(),
            sid1.clone(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        let epoch_before_close = panel.board_state.view_transition_epoch;
        let dir_before_close = panel.board_state.view_transition_dir;
        assert!(epoch_before_close > 0);
        panel.close_board_drawer(cx);
        assert!(panel.board_state.active_modal.is_none());
        assert_eq!(panel.board_state.view_transition_epoch, epoch_before_close);
        assert!(
            (panel.board_state.view_transition_dir - dir_before_close).abs()
                < 1e-4
        );
        assert_eq!(panel.board_state.agent_switch_epoch, 0);

        panel.enter_board_session(sid1, cx);
        panel.board_state.select_agent("w-epoch".into());
        panel.prepare_for_sign_out(LlmConfig::default(), cx);
        assert_eq!(panel.board_state.view_transition_epoch, 0);
        assert_eq!(panel.board_state.agent_switch_epoch, 0);
    });

    drop(panel);
    drop(host);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn work_switch_morphs_stable_donut_and_keeps_context_card_height_invariant(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "work-switch-donut-morph");
    drain_board_startup(&vcx);

    for locale in [Locale::ZhCn, Locale::En] {
        let target_fill_work = panel.update(&mut vcx, |panel, cx| {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(locale);
            panel.sync_i18n(i18n, cx);
            let mut group = make_session_group("s-morph", TestGroupState::Done);
            let mut worker = make_worker(
                "w-heavy",
                WorkAccessMode::ReadWrite,
                false,
                false,
                false,
                120_000,
            );
            worker.title =
                "DeepContextWorkWithLongTitleForMorphAndHeightStability".into();
            group.child_workers = vec![worker];
            panel.board_snapshot.sessions = vec![group];
            panel.surface = StudioSurface::Board;
            panel.board_state.board_width_px = 1180.0;
            panel.board_state.enter_session("s-morph".into());
            // Clear initial view transition so only agent switch runs below.
            panel.board_state.view_transition_epoch = 0;
            cx.notify();

            let reports = panel.build_session_context_reports(
                &panel.board_snapshot.sessions[0],
            );
            let work_rep = &reports[1];
            ((work_rep.used_tokens as f32)
                / (work_rep.context_window_tokens.max(1) as f32))
                .clamp(0.0, 1.0)
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            settle_board_frames(&mut vcx, 60),
            "initial session layout must settle ({locale:?})"
        );
        assert_eq!(vcx.update(Window::simulate_next_frame), 0);

        let (initial_fill, card_before, body_before) = (
            vcx.update(|window, cx| {
                debug_donut_displayed_angles("board-ctx-donut", window, cx)
                    .expect("stable board-ctx-donut must be registered")
                    .0
            }),
            vcx.debug_bounds("board-context-report-card")
                .expect("card bounds"),
            vcx.debug_bounds("board-context-report-body")
                .expect("body bounds"),
        );
        assert!(
            (target_fill_work - initial_fill).abs() > 0.05,
            "test fixture requires distinct router ({initial_fill}) vs work ({target_fill_work}) fill ratio"
        );

        panel.update(&mut vcx, |panel, cx| {
            panel.board_state.select_agent("w-heavy".into());
            cx.notify();
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let mid_cb = vcx.update(Window::simulate_next_frame);
        assert!(
            mid_cb > 0,
            "switching work must schedule donut & bar morph frames ({locale:?})"
        );
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let mid_fill = vcx.update(|window, cx| {
            debug_donut_displayed_angles("board-ctx-donut", window, cx)
                .expect("stable donut mid-flight")
                .0
        });
        assert!(
            mid_fill > initial_fill + 1e-4
                && mid_fill < target_fill_work - 1e-4,
            "donut fill_ratio must morph smoothly between {initial_fill} and {target_fill_work}, got {mid_fill}"
        );

        let card_mid = vcx
            .debug_bounds("board-context-report-card")
            .expect("card mid bounds");
        let body_mid = vcx
            .debug_bounds("board-context-report-body")
            .expect("body mid bounds");
        let card_mid_h = f32::from(card_mid.size.height);
        let card_before_h = f32::from(card_before.size.height);
        let body_mid_y = f32::from(body_mid.origin.y);
        let body_before_y = f32::from(body_before.origin.y);
        let body_mid_h = f32::from(body_mid.size.height);
        let body_before_h = f32::from(body_before.size.height);
        assert!(
            (card_mid_h - card_before_h).abs() < 0.01,
            "card height changed mid-morph ({locale:?}): before={card_before_h}, mid={card_mid_h}, body_h=({body_before_h}->{body_mid_h}), body_y=({body_before_y}->{body_mid_y})"
        );
        assert!(
            (body_mid_y - body_before_y).abs() < 0.01,
            "body_y changed mid-morph ({locale:?}): before={body_before_y}, mid={body_mid_y}"
        );

        assert!(
            settle_board_frames(&mut vcx, 60),
            "work switch animations must settle to 0 callbacks ({locale:?})"
        );
        let settled_fill = vcx.update(|window, cx| {
            debug_donut_displayed_angles("board-ctx-donut", window, cx)
                .expect("settled donut")
                .0
        });
        assert!(
            (settled_fill - target_fill_work).abs() < 1e-3,
            "settled donut fill {settled_fill} != target {target_fill_work}"
        );

        let card_after = vcx
            .debug_bounds("board-context-report-card")
            .expect("card after bounds");
        let body_after = vcx
            .debug_bounds("board-context-report-body")
            .expect("body after bounds");
        let card_after_h = f32::from(card_after.size.height);
        let body_after_y = f32::from(body_after.origin.y);
        assert!(
            (card_after_h - card_before_h).abs() < 0.01,
            "card height changed after settle ({locale:?}): before={card_before_h}, after={card_after_h}, body_y_before={body_before_y}, body_y_after={body_after_y}"
        );
        assert!(
            (body_after_y - body_before_y).abs() < 0.01,
            "body_y changed after settle ({locale:?}): before={body_before_y}, after={body_after_y}"
        );
    }

    drop(panel);
    drop(host);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn global_tasks_and_turn_ledger_bidirectional_collapse_glide_and_unmount_when_settled(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "bidirectional-collapsibles");
    drain_board_startup(&vcx);

    let mut sessions = Vec::new();
    for idx in 1_u64..=7 {
        let mut g =
            make_session_group(&format!("col-{idx}"), TestGroupState::Done);
        g.title = format!("CollapseTask{idx}");
        g.updated_at = 1_760_000_000_000 + (8 - idx) * 1_000;
        if idx == 1 {
            g.turn_usage_index = SessionTurnUsageIndex {
                total_turns: 3,
                tracked_turn_ids: vec![
                    "t-1".into(),
                    "t-2".into(),
                    "t-3".into(),
                ],
                untracked_turn_count: 0,
                tracking: SessionTurnTracking::Ready,
            };
        }
        sessions.push(g);
    }

    let overflow_lbl = panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        panel.board_snapshot.sessions = sessions;
        panel
            .board_credits
            .reset_for_mode(BillingMode::FlowyCloudJwt);
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_global();
        panel.board_state.view_transition_epoch = 0;
        cx.notify();
        panel.tf("board.card_a11y", &[("title", "CollapseTask7")])
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        settle_board_frames(&mut vcx, 16),
        "initial Global layout/scrollbar mount must settle"
    );
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);

    let collapsed_band_h = f32::from(
        vcx.debug_bounds("board-multi-task-band")
            .expect("multi task band collapsed")
            .size
            .height,
    );
    vcx.update(|window, _| {
        assert!(window.find_all_by_label(&overflow_lbl).is_empty());
    });

    // First expand glides smoothly through intermediate height to full height.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.tasks_expanded = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(32));
    assert!(vcx.update(Window::simulate_next_frame) > 0);
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let mid_expand_h = f32::from(
        vcx.debug_bounds("board-multi-task-band")
            .expect("multi task band mid expand")
            .size
            .height,
    );
    assert!(settle_board_frames(&mut vcx, 80));
    let full_band_h = f32::from(
        vcx.debug_bounds("board-multi-task-band")
            .expect("multi task band expanded")
            .size
            .height,
    );
    assert!(
        mid_expand_h > collapsed_band_h + 1.0
            && mid_expand_h < full_band_h - 1.0,
        "first tasks expand must glide smoothly: collapsed={collapsed_band_h}, mid={mid_expand_h}, full={full_band_h}"
    );
    vcx.update(|window, _| {
        assert!(!window.find_all_by_label(&overflow_lbl).is_empty());
    });

    // Collapse glides smoothly back and unmounts overflow interactive rows when settled.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.tasks_expanded = false;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 80));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let recollapsed_h = f32::from(
        vcx.debug_bounds("board-multi-task-band")
            .expect("multi task band recollapsed")
            .size
            .height,
    );
    assert!(
        (recollapsed_h - collapsed_band_h).abs() <= 1.0,
        "collapsed height {recollapsed_h} != initial {collapsed_band_h}"
    );
    vcx.update(|window, _| {
        assert!(
            window.find_all_by_label(&overflow_lbl).is_empty(),
            "settled collapsed overflow rows must unmount"
        );
    });

    // Session Turn Ledger bidirectional expand/collapse.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.enter_session("col-1".into());
        panel.board_state.view_transition_epoch = 0;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        settle_board_frames(&mut vcx, 16),
        "initial Global layout/scrollbar mount must settle"
    );
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);
    let ledger_collapsed_h = f32::from(
        vcx.debug_bounds("board-turn-ledger-card")
            .expect("ledger card collapsed")
            .size
            .height,
    );
    vcx.update(|window, _| {
        assert!(window.find_all_by_label("Turn #1").is_empty());
    });

    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.show_turn_ledger = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(32));
    assert!(vcx.update(Window::simulate_next_frame) > 0);
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let ledger_mid_h = f32::from(
        vcx.debug_bounds("board-turn-ledger-card")
            .expect("ledger card mid")
            .size
            .height,
    );
    assert!(settle_board_frames(&mut vcx, 80));
    let ledger_full_h = f32::from(
        vcx.debug_bounds("board-turn-ledger-card")
            .expect("ledger card full")
            .size
            .height,
    );
    assert!(
        ledger_mid_h > ledger_collapsed_h + 1.0
            && ledger_mid_h < ledger_full_h - 1.0,
        "first turn-ledger expand must glide: collapsed={ledger_collapsed_h}, mid={ledger_mid_h}, full={ledger_full_h}"
    );
    vcx.update(|window, _| {
        assert!(!window.find_all_by_label("Turn #1").is_empty());
        assert!(!window.find_all_by_label("Turn #3").is_empty());
    });

    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.show_turn_ledger = false;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 80));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let ledger_recollapsed_h = f32::from(
        vcx.debug_bounds("board-turn-ledger-card")
            .expect("ledger card recollapsed")
            .size
            .height,
    );
    assert!((ledger_recollapsed_h - ledger_collapsed_h).abs() <= 1.0);
    vcx.update(|window, _| {
        assert!(
            window.find_all_by_label("Turn #1").is_empty(),
            "settled collapsed turn-ledger rows must unmount"
        );
    });

    drop(panel);
    drop(host);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn reduced_motion_snaps_board_transitions_collapsibles_and_charts_in_one_frame(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "reduced-motion-snap");
    drain_board_startup(&vcx);
    vcx.update(|_, cx| {
        cx.set_reduce_motion(true);
        flowy_ui::install_scrollbar_motion(cx, MotionPolicy::Reduced);
    });

    let mut sessions = Vec::new();
    for idx in 1_u64..=7 {
        let mut g =
            make_session_group(&format!("red-{idx}"), TestGroupState::Done);
        g.title = format!("ReducedTask{idx}");
        g.updated_at = 1_760_000_000_000 + (8 - idx) * 1_000;
        if idx == 1 {
            let mut w = make_worker(
                "w-red",
                WorkAccessMode::ReadWrite,
                false,
                false,
                false,
                80_000,
            );
            w.title = "ReducedWorker".into();
            g.child_workers = vec![w];
            g.turn_usage_index = SessionTurnUsageIndex {
                total_turns: 2,
                tracked_turn_ids: vec!["rt-1".into(), "rt-2".into()],
                untracked_turn_count: 0,
                tracking: SessionTurnTracking::Ready,
            };
        }
        sessions.push(g);
    }

    panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        panel.board_snapshot.sessions = sessions;
        panel
            .board_credits
            .reset_for_mode(BillingMode::FlowyCloudJwt);
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_global();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        settle_board_frames(&mut vcx, 16),
        "initial Global layout/scrollbar mount must settle"
    );
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);

    // Granularity switch + tasks_expanded snap in 1 frame with 0 callbacks.
    panel.update(&mut vcx, |panel, cx| {
        panel.set_board_granularity(BoardGranularity::Month, cx);
        panel.board_state.tasks_expanded = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);

    // Scope switch + agent switch + turn ledger toggle snap in 1 frame with 0 callbacks.
    panel.update(&mut vcx, |panel, cx| {
        panel.enter_board_session("red-1".into(), cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);

    panel.update(&mut vcx, |panel, cx| {
        panel.board_state.select_agent("w-red".into());
        panel.board_state.show_turn_ledger = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);
    vcx.update(|window, _| {
        assert!(!window.find_all_by_label("Turn #1").is_empty());
    });

    drop(panel);
    drop(host);
    drop(vcx);
    let _ = std::fs::remove_dir_all(root);
}

struct MiniBarsHarness {
    values: Vec<f32>,
    policy: MotionPolicy,
    bars_id: &'static str,
}

impl Render for MiniBarsHarness {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        let theme =
            flowy_ui::ResolvedTheme::resolve(ThemeOptions::default(), false);
        let bars: Vec<BarDatum> = self
            .values
            .iter()
            .enumerate()
            .map(|(i, &value)| BarDatum {
                x_label: format!("B{i}"),
                y_label: format!("{value:.0}"),
                value,
                color: theme.viz_blue(),
            })
            .collect();
        div().w(gpui::px(280.)).h(gpui::px(120.)).child(
            InteractiveBarChart::new(self.bars_id, bars, gpui::px(80.), theme)
                .motion_policy(self.policy),
        )
    }
}

#[gpui::test]
fn mini_bars_morph_heights_across_frames_settle_and_snap_on_reduced(
    cx: &mut TestAppContext,
) {
    // Full motion: bar heights morph smoothly and settle to 0 callbacks.
    let (view, vcx) = cx.add_window_view(|_, _| MiniBarsHarness {
        values: vec![10.0, 50.0, 100.0, 20.0],
        policy: MotionPolicy::Full,
        bars_id: "test-mini-bars-full",
    });
    let notify_count = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let notify_counter = notify_count.clone();
    let _obs = vcx.update(|_, cx| {
        cx.observe(&view, move |_, _| {
            notify_counter.set(notify_counter.get() + 1);
        })
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    // The cursor starts over the first column, so the initial hover sync may
    // request one frame; the chart must then settle to 0 callbacks.
    assert!(settle_board_frames(vcx, 8), "initial MiniBars must settle");
    let start_ratios = vcx.update(|window, cx| {
        debug_bar_displayed_ratios("test-mini-bars-full", window, cx)
            .expect("initial bar ratios")
    });
    assert!((start_ratios[0] - 0.10).abs() < 0.02);
    assert!((start_ratios[2] - 1.0).abs() < 0.02);

    // Hover enters and leaves through the view-notify path, so the highlight
    // and tooltip repaint on the next frame without any `window.refresh()`.
    let before_hover_notifies = notify_count.get();
    vcx.simulate_mouse_move(
        gpui::point(gpui::px(80.), gpui::px(40.)),
        None,
        gpui::Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        notify_count.get() > before_hover_notifies,
        "hovering a MiniBars column must notify the view so the highlight repaints"
    );
    let entered_hover_notifies = notify_count.get();
    vcx.simulate_mouse_move(
        gpui::point(gpui::px(900.), gpui::px(700.)),
        None,
        gpui::Modifiers::none(),
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        notify_count.get() > entered_hover_notifies,
        "leaving the MiniBars column must notify the view so the highlight clears"
    );

    // Updating values morphs bar ratios across frames and settles cleanly.
    view.update(vcx, |v, cx| {
        v.values = vec![100.0, 20.0, 25.0, 80.0];
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(32));
    assert!(
        vcx.update(Window::simulate_next_frame) > 0,
        "MiniBars value change must schedule morph frames"
    );
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let mid_ratios = vcx.update(|window, cx| {
        debug_bar_displayed_ratios("test-mini-bars-full", window, cx)
            .expect("mid-flight bar ratios")
    });
    assert!(
        mid_ratios[0] > start_ratios[0] + 0.05 && mid_ratios[0] < 0.95,
        "bar 0 must morph smoothly between {} and 1.0, got {}",
        start_ratios[0],
        mid_ratios[0]
    );
    assert!(
        mid_ratios[2] < start_ratios[2] - 0.05 && mid_ratios[2] > 0.28,
        "bar 2 must morph smoothly between {} and 0.25, got {}",
        start_ratios[2],
        mid_ratios[2]
    );

    assert!(
        settle_board_frames(vcx, 60),
        "MiniBars morph must settle to 0 callbacks"
    );
    let end_ratios = vcx.update(|window, cx| {
        debug_bar_displayed_ratios("test-mini-bars-full", window, cx)
            .expect("settled bar ratios")
    });
    assert!((end_ratios[0] - 1.0).abs() < 0.01);
    assert!((end_ratios[2] - 0.25).abs() < 0.01);
    assert!((end_ratios[3] - 0.80).abs() < 0.01);

    // Reduced motion snaps bar ratios in 1 frame with 0 remaining callbacks.
    let (red_view, red_vcx) = cx.add_window_view(|_, _| MiniBarsHarness {
        values: vec![10.0, 100.0],
        policy: MotionPolicy::Reduced,
        bars_id: "test-mini-bars-reduced",
    });
    red_vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        settle_board_frames(red_vcx, 8),
        "initial reduced MiniBars must settle"
    );

    red_view.update(red_vcx, |v, cx| {
        v.values = vec![100.0, 20.0];
        cx.notify();
    });
    red_vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(red_vcx.update(Window::simulate_next_frame), 0);
    let snapped = red_vcx.update(|window, cx| {
        debug_bar_displayed_ratios("test-mini-bars-reduced", window, cx)
            .expect("reduced snapped ratios")
    });
    assert!((snapped[0] - 1.0).abs() < 0.01);
    assert!((snapped[1] - 0.20).abs() < 0.01);
}

#[gpui::test]
fn open_board_reentry_from_chat_resets_transition_epoch_and_schedules_zero_frames(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "board-reentry-reset");
    drain_board_startup(&vcx);
    let sid = panel.update(&mut vcx, |panel, cx| {
        panel.open_board(cx);
        let sid = panel.agent.create_session().expect("create session");
        panel.enter_board_session(sid.clone(), cx);
        sid
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    let epoch_before = panel.read_with(&vcx, |panel, _| {
        (
            panel.surface,
            panel.board_state.view_transition_epoch,
            panel.board_state.view_transition_dir,
        )
    });
    assert_eq!(epoch_before.0, StudioSurface::Board);
    assert!(epoch_before.1 > 0);
    assert!((epoch_before.2 - 1.0).abs() < 1e-4);
    assert_eq!(
        panel.read_with(&vcx, |panel, _| panel.board_state.scope.clone()),
        BoardScope::Session(sid)
    );

    // Calling `open_board` while already on Board must preserve the transition epoch.
    panel.update(&mut vcx, StudioPanel::open_board);
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));
    assert_eq!(
        panel.read_with(&vcx, |panel, _| panel
            .board_state
            .view_transition_epoch),
        epoch_before.1
    );

    // Leaving Board to Chat and returning via `open_board` must reset epoch so no
    // stale slide-in transition replays on re-entry.
    panel.update(&mut vcx, |panel, cx| {
        panel.surface = StudioSurface::Chat;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    panel.update(&mut vcx, StudioPanel::open_board);
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let after_reentry = panel.read_with(&vcx, |panel, _| {
        (
            panel.surface,
            panel.board_state.view_transition_epoch,
            panel.board_state.view_transition_dir,
        )
    });
    assert_eq!(after_reentry.0, StudioSurface::Board);
    assert_eq!(after_reentry.1, 0);
    assert!((after_reentry.2 - 1.0).abs() < 1e-4);
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

fn advance_chat_modal_frames(vcx: &mut VisualTestContext) {
    for step in 0..24 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(48));
        vcx.run_until_parked();
        let pending = vcx.update(|window, cx| {
            let pending = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            pending
        });
        if step >= 4 && pending == 0 {
            break;
        }
    }
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
}

#[gpui::test]
fn chat_agent_trace_modal_opens_switches_filters_with_zero_jitter_and_closes_cleanly(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_sized_board_modal_host_with_overlays(
            cx,
            "chat-agent-trace-modal",
            gpui::px(1200.),
            gpui::px(1600.),
            true,
        );
    drain_board_startup(&vcx);

    let queue = flowy_agent::AcceptanceQueue::new(root.join("trace-q"));
    let (sid1, sid2, all_lbl, warn_lbl) =
        panel.update(&mut vcx, |panel, cx| {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(Locale::En);
            panel.sync_i18n(i18n, cx);
            let sid1 = panel.agent.create_session().expect("create sid1");
            let sid2 = panel.agent.create_session().expect("create sid2");
            // Seed sid2 synchronously with a user turn so `open_session(&sid2)`
            // stays on `StudioSurface::Chat` without sleeping for background IO.
            panel.agent.select_session(&sid2).expect("select sid2");
            panel.agent.send("second session msg").expect("send sid2");
            let _ = panel
                .agent
                .cancel_task(flowy_agent::TaskTarget::Session(sid2.clone()));
            assert!(
                panel.agent.has_messages(),
                "sid2 must synchronously have messages after send()"
            );
            let mut receipts = Vec::new();
            for idx in 0..12_u64 {
                let mut msg = queue
                    .accept(
                        Some(&sid1),
                        &format!("step-{idx} token=sk-secret-123456"),
                        10 + idx,
                    )
                    .expect("accept receipt");
                msg.target_session_id = Some(sid1.clone());
                receipts.push((msg, ReceiptState::Running));
            }
            panel.visible_receipts = receipts;
            panel.agent.select_session(&sid1).expect("select sid1");
            // Keep an old Board session scope around to ensure Chat live-refresh
            // does not falsely evict a Chat-opened AgentTrace modal.
            panel.board_state.scope = BoardScope::Session(sid2.clone());
            panel.surface = StudioSurface::Chat;
            panel.refresh_board_snapshot();
            cx.notify();
            (
                sid1,
                sid2,
                panel.tf("board.trace_filter_all_count", &[("count", "12")]),
                panel.tf("board.trace_filter_warn_count", &[("count", "0")]),
            )
        });
    advance_chat_modal_frames(&mut vcx);

    // Hostile check: empty session_id must not open either modal, and
    // ContextDetail must stay rejected on Home / Automation surfaces.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal("   ".into(), cx);
        assert!(panel.board_state.active_modal.is_none());
        panel.open_session_context_modal(
            "   ".into(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        assert!(panel.board_state.active_modal.is_none());

        panel.surface = StudioSurface::Home;
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        assert!(panel.active_board_modal_scope().is_none());
        assert!(panel.board_modal_layer(&cx.entity(), cx).is_none());
        panel.refresh_board_snapshot();
        assert!(panel.board_state.active_modal.is_none());
        panel.surface = StudioSurface::Chat;
        assert!(
            panel.cached_diagnostics.is_none(),
            "cached_diagnostics must stay None when neither Diagnostics nor AgentTrace is open"
        );
    });

    // Open AgentTrace modal while on StudioSurface::Chat.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal(sid1.clone(), cx);
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert_eq!(panel.active_board_modal_scope(), Some("board-agent-trace"));
        let cached = panel
            .cached_trace
            .as_ref()
            .expect("cached_trace must be populated");
        assert_eq!(cached.0, sid1);
        assert_eq!(cached.1.len(), 12);
    });
    advance_chat_modal_frames(&mut vcx);

    panel.read_with(&vcx, |panel, cx| {
        let host = panel.ui.overlays.read(cx);
        assert!(host.modal_active());
        assert_eq!(host.active_scope().as_deref(), Some("board-agent-trace"));
    });
    let bounds_all = vcx
        .debug_bounds("board-agent-trace-modal")
        .expect("AgentTrace modal must render at window root from Chat");
    let h_all = f32::from(bounds_all.size.height);
    assert!(
        (h_all - 620.0).abs() < 0.01,
        "AgentTrace modal outer height must lock to 620px, got {h_all}"
    );
    assert!(
        vcx.debug_bounds("board-agent-trace-empty").is_none(),
        "All filter with 12 rows must not mount empty card"
    );

    // Switch SegmentedControl filter All (12 overflowing rows) -> WarnAndError (0 rows / empty card).
    let warn_tab_bounds = vcx.update(|window, _| {
        let warn_tab = window.find_by_label(&warn_lbl);
        assert!(warn_tab.visible(), "warn filter option must be visible");
        warn_tab.bounds()
    });
    vcx.simulate_click(warn_tab_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds_warn_mid = vcx
        .debug_bounds("board-agent-trace-modal")
        .expect("AgentTrace modal mid-switch");
    assert!(
        (f32::from(bounds_warn_mid.size.height) - h_all).abs() < 0.01,
        "AgentTrace height jittered mid-filter switch: {h_all} -> {}",
        f32::from(bounds_warn_mid.size.height)
    );
    advance_chat_modal_frames(&mut vcx);
    let bounds_warn = vcx
        .debug_bounds("board-agent-trace-modal")
        .expect("AgentTrace modal after warn filter");
    let h_warn = f32::from(bounds_warn.size.height);
    assert!(
        (h_warn - h_all).abs() < 0.01,
        "AgentTrace outer height must not jump when switching All -> WarnAndError: {h_all} vs {h_warn}"
    );
    panel.read_with(&vcx, |panel, _| {
        assert_eq!(panel.trace_filter, TraceFilter::WarnAndError);
    });
    assert!(
        vcx.debug_bounds("board-agent-trace-empty").is_some(),
        "empty trace card must mount for 0 warns"
    );

    // Switch back WarnAndError -> All and verify 0px height delta.
    let all_tab_bounds = vcx.update(|window, _| {
        let all_tab = window.find_by_label(&all_lbl);
        assert!(all_tab.visible(), "all filter option must be visible");
        all_tab.bounds()
    });
    vcx.simulate_click(all_tab_bounds.center(), gpui::Modifiers::none());
    advance_chat_modal_frames(&mut vcx);
    let bounds_back = vcx
        .debug_bounds("board-agent-trace-modal")
        .expect("AgentTrace modal after All filter");
    assert!(
        (f32::from(bounds_back.size.height) - h_all).abs() < 0.01,
        "AgentTrace outer height drifted returning to All: {h_all} vs {}",
        f32::from(bounds_back.size.height)
    );
    panel.read_with(&vcx, |panel, _| {
        assert_eq!(panel.trace_filter, TraceFilter::All);
    });
    assert!(
        vcx.debug_bounds("board-agent-trace-empty").is_none(),
        "returning to All must unmount empty trace card"
    );

    // Live refresh on Chat preserves valid modal for active sid1, but evicts stale sid2 modal.
    panel.update(&mut vcx, |panel, _| {
        panel.refresh_board_snapshot();
        assert!(panel.board_state.active_modal.is_some());
    });
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal(sid2.clone(), cx);
        panel.refresh_board_snapshot();
        assert!(
            panel.board_state.active_modal.is_none(),
            "stale Chat AgentTrace targeting another session must close on refresh"
        );
    });

    // Close Path 1: Escape via OverlayHost.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal(sid1.clone(), cx);
    });
    advance_chat_modal_frames(&mut vcx);
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.read_with(&vcx, |panel, cx| {
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.cached_trace.is_none());
        assert!(!panel.ui.overlays.read(cx).modal_active());
    });
    assert!(vcx.debug_bounds("board-agent-trace-modal").is_none());

    // Close Path 2: outside backdrop click via OverlayHost.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal(sid1.clone(), cx);
    });
    advance_chat_modal_frames(&mut vcx);
    vcx.simulate_click(
        gpui::point(gpui::px(8.), gpui::px(8.)),
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.read_with(&vcx, |panel, _| {
        assert!(panel.board_state.active_modal.is_none());
    });
    assert!(vcx.debug_bounds("board-agent-trace-modal").is_none());

    // Close Path 3: dismiss_overlay.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal(sid1.clone(), cx);
        assert!(panel.dismiss_overlay("board-agent-trace", cx));
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.cached_trace.is_none());
    });

    // Close Path 4: switching sessions within Chat (`open_session(&sid2)`) closes AgentTrace.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_trace_modal(sid1.clone(), cx);
        panel.open_session(&sid2, cx);
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(
            panel.board_state.active_modal.is_none(),
            "open_session must close Chat-opened AgentTrace modal"
        );
        assert!(panel.cached_trace.is_none());
    });

    // Close Path 5 & 6: switching away to Home or Automation closes modal.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session(&sid1, cx);
        panel.surface = StudioSurface::Chat;
        panel.open_session_trace_modal(sid1.clone(), cx);
        panel.set_surface(StudioSurface::Home, cx);
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.cached_trace.is_none());

        panel.surface = StudioSurface::Chat;
        panel.open_session_trace_modal(sid1.clone(), cx);
        panel.set_surface(StudioSurface::Automation, cx);
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.cached_trace.is_none());

        // Close Path 6b: open_board from Chat closes Chat-opened AgentTrace modal.
        panel.surface = StudioSurface::Chat;
        panel.open_session_trace_modal(sid1.clone(), cx);
        panel.open_board(cx);
        assert_eq!(panel.surface, StudioSurface::Board);
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.cached_trace.is_none());
    });

    // Close Path 7: prepare_for_sign_out clears Chat-opened AgentTrace + cached_trace.
    panel.update(&mut vcx, |panel, cx| {
        panel.surface = StudioSurface::Chat;
        panel.open_session_trace_modal(sid1, cx);
        panel.prepare_for_sign_out(LlmConfig::default(), cx);
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.cached_trace.is_none());
    });

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn chat_context_detail_modal_locks_560px_and_closes_across_all_seven_paths(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_sized_board_modal_host_with_overlays(
            cx,
            "chat-context-detail-modal",
            gpui::px(1200.),
            gpui::px(1600.),
            true,
        );
    drain_board_startup(&vcx);

    let (sid1, sid2) = panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        let sid1 = panel.agent.create_session().expect("create sid1");
        let sid2 = panel.agent.create_session().expect("create sid2");
        panel.agent.select_session(&sid2).expect("select sid2");
        panel
            .agent
            .send("second session ctx msg")
            .expect("send sid2");
        let _ = panel
            .agent
            .cancel_task(flowy_agent::TaskTarget::Session(sid2.clone()));
        panel.agent.select_session(&sid1).expect("select sid1");
        panel.surface = StudioSurface::Chat;
        panel.refresh_board_snapshot();
        cx.notify();
        (sid1, sid2)
    });
    advance_chat_modal_frames(&mut vcx);

    // Open ContextDetail modal on StudioSurface::Chat -> fixed 560px height + OverlayHost active.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::ConversationHistory,
            cx,
        );
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert_eq!(
            panel.active_board_modal_scope(),
            Some("board-context-detail")
        );
    });
    advance_chat_modal_frames(&mut vcx);

    panel.read_with(&vcx, |panel, cx| {
        let host = panel.ui.overlays.read(cx);
        assert!(host.modal_active());
        assert_eq!(
            host.active_scope().as_deref(),
            Some("board-context-detail")
        );
    });
    let bounds = vcx
        .debug_bounds("board-context-detail-modal")
        .expect("ContextDetail modal must render at window root from Chat");
    assert!(
        (f32::from(bounds.size.height) - 560.0).abs() < 0.01,
        "Chat ContextDetail modal must lock 560px height, got {:?}",
        bounds.size.height
    );

    // Close Path 1: close_board_modal.
    panel.update(&mut vcx, |panel, cx| {
        panel.close_board_modal(cx);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Close Path 2: Escape key via OverlayHost.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
    });
    advance_chat_modal_frames(&mut vcx);
    vcx.simulate_keystrokes("escape");
    advance_chat_modal_frames(&mut vcx);
    panel.read_with(&vcx, |panel, _| {
        assert!(
            panel.board_state.active_modal.is_none(),
            "Escape must close Chat ContextDetail modal"
        );
    });

    // Close Path 3: dismiss_overlay.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        assert!(panel.dismiss_overlay("board-context-detail", cx));
        assert!(panel.board_state.active_modal.is_none());
    });

    // Close Path 4: switching sessions within Chat closes ContextDetail.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.open_session(&sid2, cx);
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Close Path 5 & 6: set_surface(Home / Automation) and open_board close ContextDetail.
    panel.update(&mut vcx, |panel, cx| {
        panel.open_session(&sid1, cx);
        panel.surface = StudioSurface::Chat;
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.set_surface(StudioSurface::Home, cx);
        assert!(panel.board_state.active_modal.is_none());

        panel.surface = StudioSurface::Chat;
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.set_surface(StudioSurface::Automation, cx);
        assert!(panel.board_state.active_modal.is_none());

        panel.surface = StudioSurface::Chat;
        panel.open_session_context_modal(
            sid1.clone(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.open_board(cx);
        assert_eq!(panel.surface, StudioSurface::Board);
        assert!(panel.board_state.active_modal.is_none());
    });

    // Close Path 7: prepare_for_sign_out + stale session eviction in refresh_board_snapshot.
    panel.update(&mut vcx, |panel, cx| {
        panel.surface = StudioSurface::Chat;
        panel.open_session_context_modal(
            "nonexistent-stale-session".into(),
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.refresh_board_snapshot();
        assert!(
            panel.board_state.active_modal.is_none(),
            "stale session ContextDetail modal must evict during refresh_board_snapshot"
        );

        panel.open_session_context_modal(
            sid1,
            ROUTER_AGENT_ID.into(),
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        panel.prepare_for_sign_out(LlmConfig::default(), cx);
        assert!(panel.board_state.active_modal.is_none());
    });

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn context_detail_modal_keeps_fixed_height_between_populated_and_empty_report(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) =
        open_tall_board_modal_host(cx, "context-detail-fixed-height");
    drain_board_startup(&vcx);

    let sid1 = panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        let sid1 = panel.agent.create_session().expect("create sid1");
        panel.refresh_board_snapshot();
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        if let Some(group) = panel
            .board_snapshot
            .sessions
            .iter_mut()
            .find(|g| g.session_id == sid1)
        {
            group.router_context_stats = AgentContextStats {
                message_count: 14,
                user_chars: 12_000,
                assistant_chars: 28_000,
                tool_chars: 9_500,
                tool_call_count: 8,
                snapshot_chars: 4_200,
                verification_count: 3,
                contract_item_count: 4,
                skill_mentions: vec![
                    "flowy/xlsx-audit".into(),
                    "flowy/deck-polish".into(),
                    "flowy/doc-lint".into(),
                ],
                mcp_tools: vec![
                    "mcp__sec_edgar".into(),
                    "mcp__github".into(),
                    "mcp__sql".into(),
                ],
                latest_reported_context: None,
            };
        }
        panel.enter_board_session(sid1.clone(), cx);
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1.clone(),
            ContextCategoryKind::SkillsMcp,
            cx,
        );
        cx.notify();
        sid1
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    let populated_bounds = vcx
        .debug_bounds("board-context-detail-modal")
        .expect("populated ContextDetail modal bounds");
    let populated_h = f32::from(populated_bounds.size.height);
    assert!(
        (populated_h - 560.0).abs() < 0.01,
        "ContextDetail modal must lock fixed 560px height when populated, got {populated_h}"
    );

    // Switch to an empty report (no matching session group) -> outer height must stay 560px.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_snapshot.sessions.clear();
        panel.open_board_context_detail(
            ROUTER_AGENT_ID.into(),
            sid1,
            ContextCategoryKind::SystemPrompt,
            cx,
        );
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(settle_board_frames(&mut vcx, 60));

    let empty_bounds = vcx
        .debug_bounds("board-context-detail-modal")
        .expect("empty ContextDetail modal bounds");
    let empty_h = f32::from(empty_bounds.size.height);
    assert!(
        (populated_h - empty_h).abs() < 0.01,
        "ContextDetail modal outer height jumped between populated ({populated_h}) and empty ({empty_h})"
    );

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn context_reports_upgrade_independently_to_provider_reported_and_calibrate_sum()
 {
    use crate::board::context_report::{
        cache_hit_pct, format_tokens_with_accuracy,
    };
    use crate::ports::ContextAccuracy;
    use flowy_agent::ReportedContextUsage;

    let mut worker_reported = make_worker(
        "w-measured",
        WorkAccessMode::ReadWrite,
        false,
        false,
        false,
        4_000,
    );
    worker_reported.context_stats.latest_reported_context =
        Some(ReportedContextUsage {
            total_input_tokens: 64_000,
            output_tokens: 1_200,
            cache_read_tokens: Some(48_000),
            cache_write_tokens: Some(2_000),
        });
    let worker_estimated = make_worker(
        "w-est",
        WorkAccessMode::ReadOnly,
        false,
        false,
        false,
        4_000,
    );

    let mut group = make_session_group("s-ctx-indep", TestGroupState::Running);
    group.router_context_stats.latest_reported_context =
        Some(ReportedContextUsage {
            total_input_tokens: 128_000,
            output_tokens: 800,
            cache_read_tokens: Some(96_000),
            cache_write_tokens: None,
        });
    group.child_workers =
        vec![worker_reported.clone(), worker_estimated.clone()];
    let labels = ContextReportLabels::default();

    let router_rep = estimate_router_context(
        &group,
        2,
        DEFAULT_CONTEXT_WINDOW_TOKENS,
        &labels,
    );
    let measured_worker_rep = estimate_child_work_context(
        &worker_reported,
        DEFAULT_CONTEXT_WINDOW_TOKENS,
        &labels,
    );
    let estimated_worker_rep = estimate_child_work_context(
        &worker_estimated,
        DEFAULT_CONTEXT_WINDOW_TOKENS,
        &labels,
    );

    assert_eq!(router_rep.accuracy, ContextAccuracy::ProviderReported);
    assert_eq!(router_rep.used_tokens, 128_000);
    assert_eq!(router_rep.usage_pct, 50);
    assert_eq!(router_rep.cache_read_tokens, Some(96_000));
    assert_eq!(
        router_rep.categories.iter().map(|c| c.tokens).sum::<u64>(),
        128_000,
        "calibrated Router categories must sum exactly to reported total_input_tokens"
    );

    assert_eq!(
        measured_worker_rep.accuracy,
        ContextAccuracy::ProviderReported
    );
    assert_eq!(measured_worker_rep.used_tokens, 64_000);
    assert_eq!(measured_worker_rep.usage_pct, 25);
    assert_eq!(measured_worker_rep.cache_read_tokens, Some(48_000));
    assert_eq!(
        measured_worker_rep
            .categories
            .iter()
            .map(|c| c.tokens)
            .sum::<u64>(),
        64_000
    );

    // Sibling worker without reported telemetry stays Estimated (isolated).
    assert_eq!(estimated_worker_rep.accuracy, ContextAccuracy::Estimated);
    assert_eq!(estimated_worker_rep.cache_read_tokens, None);

    // ProviderReported formatting omits `~`, Estimated preserves `~`.
    assert_eq!(
        format_tokens_with_accuracy(128_000, ContextAccuracy::ProviderReported),
        "128.0K"
    );
    assert_eq!(
        format_tokens_with_accuracy(128_000, ContextAccuracy::Estimated),
        "~128.0K"
    );
    assert_eq!(cache_hit_pct(128_000, 96_000), 75);
}

#[gpui::test]
fn credits_error_kpi_card_headline_stays_within_card_inner_padding_in_english(
    cx: &TestAppContext,
) {
    let (host, panel, root, mut vcx) = open_sized_board_modal_host(
        cx,
        "kpi-credits-error-overflow",
        gpui::px(1040.),
        gpui::px(820.),
    );

    // Baseline: Ready numeric KPI establishes the single-line Row 1 height
    // (cannot compare sibling heights under `items_stretch()` + `h_full()`).
    panel.update(&mut vcx, |panel, cx| {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        panel.sync_i18n(i18n, cx);
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1040.0;
        panel
            .board_credits
            .reset_for_mode(BillingMode::FlowyCloudJwt);
        panel.board_credits.balance = CreditsViewState::Ready {
            total: 88_888,
            free: None,
            daily: None,
        };
        panel.board_credits.consumption_day =
            RemoteLoadState::Ready(ConsumptionSeries {
                dim: ConsumptionDim::Day,
                start_time: None,
                end_time: None,
                total: 12_500,
                points: vec![ConsumptionPoint {
                    bucket: "2026-12-04".into(),
                    consumed: 12_500,
                }],
            });
        cx.notify();
    });
    advance_chat_modal_frames(&mut vcx);

    let ready_tasks_card = vcx
        .debug_bounds("board-kpi-tasks-card")
        .expect("tasks KPI card rendered");
    let ready_credits_card = vcx
        .debug_bounds("board-kpi-credits-card")
        .expect("ready credits KPI card rendered");
    let ready_numeric_value = vcx
        .debug_bounds("board-kpi-credits-value")
        .expect("ready numeric credits KPI value rendered");
    assert!(
        (f32::from(ready_credits_card.origin.y)
            - f32::from(ready_tasks_card.origin.y))
        .abs()
            < 1.0,
        "expected 4-column wide KPI row: credits={ready_credits_card:?}, tasks={ready_tasks_card:?}"
    );
    let ready_card_height = f32::from(ready_credits_card.size.height);
    let ready_numeric_width = f32::from(ready_numeric_value.size.width);

    // Long secondary error label (`sub_value`) must truncate first without
    // squeezing the primary numeric KPI (`12,500`).
    panel.update(&mut vcx, |panel, cx| {
        panel.board_credits.balance = CreditsViewState::Error;
        cx.notify();
    });
    advance_chat_modal_frames(&mut vcx);
    let numeric_with_err_sub = vcx
        .debug_bounds("board-kpi-credits-value")
        .expect("numeric KPI value with error sub_value rendered");
    assert!(
        (f32::from(numeric_with_err_sub.size.width) - ready_numeric_width)
            .abs()
            < 1.0,
        "long sub_value squeezed primary numeric KPI: before={ready_numeric_width}, after={numeric_with_err_sub:?}"
    );

    // Error headline (`Could not load credits` + `Left 88,888`) must stay
    // strictly inside card inner padding without inflating Row 1 height.
    panel.update(&mut vcx, |panel, cx| {
        panel.board_credits.balance = CreditsViewState::Ready {
            total: 88_888,
            free: None,
            daily: None,
        };
        panel.board_credits.consumption_day = RemoteLoadState::Error;
        cx.notify();
    });
    advance_chat_modal_frames(&mut vcx);

    let credits_card = vcx
        .debug_bounds("board-kpi-credits-card")
        .expect("credits KPI card rendered");
    let credits_value = vcx
        .debug_bounds("board-kpi-credits-value")
        .expect("credits KPI value rendered");

    let right_inset = f32::from(credits_card.right() - credits_value.right());
    assert!(
        right_inset >= 12.0,
        "credits KPI headline overflowed inner right padding: card={credits_card:?}, value={credits_value:?}, right_inset={right_inset}"
    );
    assert!(
        f32::from(credits_card.size.height) <= ready_card_height + 2.0,
        "credits KPI error state inflated row height vs ready baseline ({ready_card_height}): credits={credits_card:?}"
    );

    drop(panel);
    drop(host);
    let _ = std::fs::remove_dir_all(root);
}
