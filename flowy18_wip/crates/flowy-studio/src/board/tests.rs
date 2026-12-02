//! Unit and headless GPUI tests for the refactored Progress Board (`board/`).

use flowy_agent::{
    LlmConfig, Model, Plan, SessionTurnTracking, SessionTurnUsageIndex,
    WorkAccessMode,
};
use flowy_i18n::{I18n, Locale};
use flowy_ui::{ThemeMode, ThemeOptions, UiContext};
use gpui::TestAppContext;
use gpui_kit::test::TestQueryExt;

use super::charts::{SparkPoint, compute_heatmap_layout, sparkline_coords};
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
    AgentContextStats, BoardKpiSummary, ChildWorkDelegation, SessionBoardGroup,
    WorkContractProgress,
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

    // Responsive heatmap bounds stay strictly clamped across narrow & ultra-wide viewports
    for w in [0.0_f32, 120.0, 240.0, 520.0, 960.0, 2400.0] {
        let layout = compute_heatmap_layout(w);
        assert!(
            (18..=42).contains(&layout.cols),
            "cols out of range for w={w}: {}",
            layout.cols
        );
        assert!(
            (9.0..=13.0).contains(&layout.cell_px),
            "cell_px out of range for w={w}: {}",
            layout.cell_px
        );
    }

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

                // Render Global Board
                vcx.update(|window, cx| window.draw(cx).clear(cx));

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
