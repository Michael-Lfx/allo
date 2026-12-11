//! Pure unit and standalone headless GPUI tests for `flowy-board`.

use std::f32::consts::TAU;

use chrono::{Datelike, Local, TimeZone, Timelike, Utc};
use flowy_agent::{ReportedContextUsage, WorkAccessMode};
use flowy_i18n::{I18n, Locale};
use flowy_studio_ports::credits::ConsumptionDim;
use flowy_studio_ports::{
    AgentContextStats, AgentPersonaRole, BoardKpiSummary, ChildWorkDelegation,
    ContextAccuracy, SessionBoardGroup, WorkContractProgress,
};
use flowy_ui::{MotionPolicy, ThemeMode, ThemeOptions};
use gpui::{
    IntoElement, ParentElement, Render, Rgba, Styled, TestAppContext,
    VisualTestContext, Window, div,
};

use crate::charts::{
    BarDatum, DonutSlice, InteractiveBarChart, InteractiveDonut, SparkPoint,
    compute_heatmap_layout, debug_bar_displayed_ratios, sparkline_coords,
};
use crate::context_report::{
    ContextCategoryKind, ContextReportLabels, DEFAULT_CONTEXT_WINDOW_TOKENS,
    cache_hit_pct, context_pressure_color, estimate_child_work_context,
    estimate_router_context, format_tokens_with_accuracy,
};
use crate::global_view::{
    MULTI_TASK_DEFAULT_VISIBLE, format_checkin_local_hm,
    format_ledger_expire_time, format_ledger_local_time,
    ledger_reason_i18n_key, parse_cloud_timestamp_to_local,
};
use crate::session_view::{AgentVisualState, sort_workers_by_urgency};
use crate::state::{
    ActivityMetric, BoardGranularity, BoardModal, BoardScope, BoardState,
    ROUTER_AGENT_ID, SessionStatusFilter, is_wide_board_layout,
    matches_session_status_filter,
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
            flowy_agent::ChildWorkState::Failed
        } else if blocker {
            flowy_agent::ChildWorkState::AwaitingApproval
        } else if running {
            flowy_agent::ChildWorkState::Running
        } else {
            flowy_agent::ChildWorkState::Completed
        },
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
    assert_eq!(MULTI_TASK_DEFAULT_VISIBLE, 5);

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

#[test]
fn context_reports_upgrade_independently_to_provider_reported_and_calibrate_sum()
 {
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
fn board_view_honest_credit_tag_distinguishes_loading_syncing_partial_and_complete(
    cx: &mut TestAppContext,
) {
    use std::collections::BTreeSet;

    use flowy_agent::{SessionTurnTracking, SessionTurnUsageIndex};
    use flowy_studio_ports::credits::{
        BillingMode, BoardCreditsSnapshot, TurnCreditsUsage,
    };

    use crate::view::{BoardDataSnapshot, BoardView};

    let mut i18n = I18n::embedded("Flowy");
    i18n.set_locale(Locale::En);
    let (view, vcx) = cx.add_window_view(|_window, cx| {
        let ui = flowy_ui::UiContext::new(ThemeOptions::default(), true, cx);
        BoardView::new(ui, i18n.clone(), cx)
    });

    let mut group = make_session_group("s-honest", TestGroupState::Running);
    group.turn_usage_index = SessionTurnUsageIndex {
        total_turns: 4,
        tracked_turn_ids: vec![
            "t1".into(),
            "t2".into(),
            "t3".into(),
            "t4".into(),
        ],
        untracked_turn_count: 0,
        tracking: SessionTurnTracking::Ready,
        active_turn_ids: BTreeSet::from(["t2".to_owned()]),
        ..SessionTurnUsageIndex::default()
    };

    let make_usage = |id: &str, calls: usize, credits: i64| TurnCreditsUsage {
        turn_id: id.into(),
        session_id: Some("s-honest".into()),
        call_count: calls,
        credits_consumed: credits,
        calls: Vec::new(),
    };

    // 1. Zero turns loaded yet -> honest turn count (never fake 0).
    let mut credits = BoardCreditsSnapshot::default();
    credits.reset_for_mode(BillingMode::FlowyCloudJwt);
    view.update(vcx, |board, cx| {
        board.sync_data(
            BoardDataSnapshot {
                credits: credits.clone(),
                ..BoardDataSnapshot::default()
            },
            cx,
        );
        let tag = board.session_honest_credit_tag(&group);
        assert!(
            tag.contains('4') && !tag.starts_with("board."),
            "0-loaded turns must show honest count tag, got: {tag}"
        );
    });

    // 2. Partial/Syncing (T#1=30, T#2 provisional=110, T#3=20, T#4 uncached) -> "160+".
    credits
        .turn_usage_mut()
        .apply_settled(make_usage("t1", 2, 30));
    credits
        .turn_usage_mut()
        .apply_provisional(make_usage("t2", 5, 110));
    credits
        .turn_usage_mut()
        .apply_settled(make_usage("t3", 2, 20));
    view.update(vcx, |board, cx| {
        board.sync_data(
            BoardDataSnapshot {
                credits: credits.clone(),
                ..BoardDataSnapshot::default()
            },
            cx,
        );
        assert_eq!(board.session_honest_credit_tag(&group), "160+");
    });

    // 3. All 4 settled & no active turns -> exact "260" without "+".
    group.turn_usage_index.active_turn_ids.clear();
    credits
        .turn_usage_mut()
        .apply_settled(make_usage("t1", 3, 40));
    credits
        .turn_usage_mut()
        .apply_settled(make_usage("t2", 7, 180));
    credits
        .turn_usage_mut()
        .apply_settled(make_usage("t4", 1, 20));
    view.update(vcx, |board, cx| {
        board.sync_data(
            BoardDataSnapshot {
                credits: credits.clone(),
                ..BoardDataSnapshot::default()
            },
            cx,
        );
        assert_eq!(board.session_honest_credit_tag(&group), "260");
    });

    // 4. Failed turn keeps honest "+" suffix.
    credits.turn_usage_mut().mark_failed("t4".into());
    view.update(vcx, |board, cx| {
        board.sync_data(
            BoardDataSnapshot {
                credits: credits.clone(),
                ..BoardDataSnapshot::default()
            },
            cx,
        );
        assert_eq!(board.session_honest_credit_tag(&group), "260+");
    });
}

#[gpui::test]
fn orchestration_tree_with_running_workers_schedules_zero_animation_frames_in_full_motion(
    cx: &mut TestAppContext,
) {
    use flowy_studio_ports::WorkBoardSnapshot;

    use crate::state::TopologyViewMode;
    use crate::view::{BoardDataSnapshot, BoardView};

    let mut i18n = I18n::embedded("Flowy");
    i18n.set_locale(Locale::En);
    let (view, vcx) = cx.add_window_view(|_window, cx| {
        let ui = flowy_ui::UiContext::new(ThemeOptions::default(), true, cx);
        BoardView::new(ui, i18n.clone(), cx)
    });

    let mut group = make_session_group("s-motion", TestGroupState::Running);
    group.child_workers = vec![
        make_worker(
            "w-run",
            WorkAccessMode::ReadWrite,
            true,
            false,
            false,
            1200,
        ),
        make_worker(
            "w-dec",
            WorkAccessMode::ReadWrite,
            false,
            true,
            false,
            900,
        ),
        make_worker(
            "w-done",
            WorkAccessMode::ReadOnly,
            false,
            false,
            false,
            600,
        ),
    ];

    view.update(vcx, |board, cx| {
        assert_eq!(
            board.theme.motion_policy(),
            MotionPolicy::Full,
            "regression test must exercise MotionPolicy::Full"
        );
        board.board_state.board_width_px = 1180.0;
        board.board_state.enter_session("s-motion".into());
        board.board_state.topology_view = TopologyViewMode::OrchestrationTree;
        board.sync_data(
            BoardDataSnapshot {
                snapshot: WorkBoardSnapshot {
                    sessions: vec![group],
                    ..WorkBoardSnapshot::default()
                },
                ..BoardDataSnapshot::default()
            },
            cx,
        );
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let edge_bounds = vcx
        .debug_bounds("board-topo-edge-column")
        .expect("board-topo-edge-column debug bounds");
    assert!(
        f32::from(edge_bounds.size.height) >= 100.0,
        "OrchestrationEdgeColumn must stretch across worker rows: {:?}",
        edge_bounds.size
    );
    assert!(
        settle_board_frames(vcx, 24),
        "orchestration tree with active workers must settle to 0 animation frames"
    );
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    assert_eq!(
        vcx.update(Window::simulate_next_frame),
        0,
        "running/decision orchestration edges must not schedule infinite CPU animation frames"
    );
}

#[gpui::test]
fn board_scope_popover_disambiguates_session_rows_from_sidebar_title(
    cx: &mut TestAppContext,
) {
    use flowy_studio_ports::WorkBoardSnapshot;
    use gpui::AppContext as _;

    use crate::view::{
        BoardDataSnapshot, BoardView, scope_option_accessible_label,
    };

    struct ScopePopoverHarness {
        board: gpui::Entity<BoardView>,
    }

    impl Render for ScopePopoverHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let popover = self.board.update(cx, |board, cx| {
                board.render_scope_popover(cx).into_any_element()
            });
            div().w(gpui::px(420.)).h(gpui::px(420.)).child(popover)
        }
    }

    for (locale, expected_suffix) in
        [(Locale::ZhCn, "直连"), (Locale::En, "Direct")]
    {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let direct_meta = i18n.t("board.direct_turn_tag");
        assert_eq!(direct_meta, expected_suffix);
        let disambiguated =
            scope_option_accessible_label("Q4 Board Motion", &direct_meta);
        assert_eq!(
            disambiguated,
            format!("Q4 Board Motion \u{00b7} {expected_suffix}")
        );
        assert_ne!(
            disambiguated, "Q4 Board Motion",
            "popover label must differ from bare sidebar session title"
        );

        let (harness, vcx) = cx.add_window_view(|_window, cx| {
            let ui =
                flowy_ui::UiContext::new(ThemeOptions::default(), true, cx);
            let board = cx.new(|cx| BoardView::new(ui, i18n.clone(), cx));
            ScopePopoverHarness { board }
        });

        let mut group = make_session_group("s-scope", TestGroupState::Done);
        group.title = "Q4 Board Motion".into();
        harness.update(vcx, |h, cx| {
            h.board.update(cx, |board, cx| {
                board.sync_data(
                    BoardDataSnapshot {
                        snapshot: WorkBoardSnapshot {
                            sessions: vec![group],
                            ..WorkBoardSnapshot::default()
                        },
                        scope_popover_open: true,
                        ..BoardDataSnapshot::default()
                    },
                    cx,
                );
            });
        });

        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
