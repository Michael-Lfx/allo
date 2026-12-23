//! Consolidated unit and GPUI visual tests for the right-hand workbench drawer.

mod team_live;

use std::path::PathBuf;

use flowy_agent::{
    ChatLine, FileChangeKind, FileEntry, TurnStatus, VerificationIssue,
};
use gpui::prelude::*;

use crate::drawer::hub::{
    can_open_deliverable_externally, deliverable_matches_query,
};
use crate::drawer::shell_view::MIN_CHAT_W;
use crate::drawer::{
    DRAWER_EXPANDED_MAX_W, DrawerTabDeck, DrawerTabId, FileIndexStatus,
    InspectedWork, MAX_DRAWER_TEXT_BYTES, PaginatedDocumentKind, PreviewBody,
    StepKind, WorkbenchDrawer, collect_step_turns, compute_drawer_width,
    compute_drawer_width_expanded, load_file_preview, probe_file_index_status,
};
use crate::panel::{ActivePopover, StudioPanel, StudioSurface};
use crate::test_support::draw_settled;

fn scratch(prefix: &str, name: &str) -> PathBuf {
    let base = crate::test_support::temp_test_path(&format!("drawer-{prefix}"));
    base.with_file_name(format!(
        "{}-{name}",
        base.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("drawer")
    ))
}

struct DockAndStudioHarness {
    dock_visible: bool,
    panel: gpui::Entity<StudioPanel>,
}

impl gpui::Render for DockAndStudioHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
            .size_full()
            .flex()
            .flex_row()
            .when(self.dock_visible, |row| {
                row.child(
                    gpui::div()
                        .w(gpui::px(flowy_ui::DOCK_WIDTH))
                        .h_full()
                        .flex_none(),
                )
            })
            .child(self.panel.clone())
    }
}

fn build_harness_at_root(
    cx: &mut gpui::TestAppContext,
    root: PathBuf,
    dock_visible: bool,
) -> (
    gpui::Entity<StudioPanel>,
    PathBuf,
    &mut gpui::VisualTestContext,
) {
    let store_root = root.clone();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let ui = flowy_ui::UiContext::new(
            flowy_ui::ThemeOptions::default(),
            false,
            cx,
        );
        let panel = cx.new(|cx| {
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        DockAndStudioHarness {
            dock_visible,
            panel,
        }
    });
    let panel = cx.read_entity(&harness, |h, _| h.panel.clone());
    (panel, root, cx)
}

fn build_harness<'a>(
    cx: &'a mut gpui::TestAppContext,
    tag: &str,
    dock_visible: bool,
) -> (
    gpui::Entity<StudioPanel>,
    PathBuf,
    &'a mut gpui::VisualTestContext,
) {
    let root =
        crate::test_support::temp_test_path(&format!("deliverables-{tag}"));
    build_harness_at_root(cx, root, dock_visible)
}

// --- Tab Deck State Machine Tests ---

#[test]
fn blank_is_unique_and_opening_existing_content_consumes_it() {
    let mut deck = DrawerTabDeck::new();
    assert_eq!(deck.tabs(), &[DrawerTabId::Blank]);
    deck.open_or_focus(DrawerTabId::Deliverables);
    deck.open_or_focus(DrawerTabId::Team);
    deck.open_or_focus(DrawerTabId::Blank);
    deck.open_or_focus(DrawerTabId::Blank);
    assert_eq!(deck.tabs().len(), 3);
    deck.open_or_focus(DrawerTabId::Deliverables);
    assert_eq!(deck.tabs(), &[DrawerTabId::Deliverables, DrawerTabId::Team]);
    assert!(deck.close(&DrawerTabId::Deliverables));
    assert_eq!(deck.active(), &DrawerTabId::Team);
    assert!(deck.close(&DrawerTabId::Team));
    assert_eq!(deck.tabs(), &[DrawerTabId::Blank]);
}

#[test]
fn reopening_file_updates_source_and_follows_only_one_hop() {
    let mut deck = DrawerTabDeck::new();
    let file = DrawerTabId::FilePreview(PathBuf::from("report.md"));
    deck.open_or_focus(DrawerTabId::Steps);
    deck.open_or_focus(file.clone());
    deck.open_or_focus(DrawerTabId::Team);
    deck.open_or_focus(file.clone());
    assert_eq!(deck.tabs().len(), 3);
    assert!(deck.close(&file));
    assert_eq!(deck.active(), &DrawerTabId::Team);
    assert!(deck.close(&DrawerTabId::Team));
    assert_eq!(deck.active(), &DrawerTabId::Steps);
}

#[test]
fn closing_background_keeps_focus_and_forgets_stale_source() {
    let mut deck = DrawerTabDeck::new();
    assert!(!deck.set_active(&DrawerTabId::Diagnostics));
    deck.open_or_focus(DrawerTabId::Steps);
    deck.open_or_focus(DrawerTabId::Team);
    deck.open_or_focus(DrawerTabId::Diagnostics);
    deck.open_or_focus(DrawerTabId::Deliverables);
    assert!(deck.set_active(&DrawerTabId::Steps));
    assert!(deck.set_active(&DrawerTabId::Diagnostics));
    assert!(deck.close(&DrawerTabId::Team));
    assert_eq!(deck.active(), &DrawerTabId::Diagnostics);
    assert!(deck.close(&DrawerTabId::Diagnostics));
    assert_eq!(deck.active(), &DrawerTabId::Steps);
    deck.on_session_changed();
    assert_eq!(deck.tabs(), &[DrawerTabId::Blank]);
}

#[test]
fn valid_source_precedes_recent_tab_selection() {
    let mut deck = DrawerTabDeck::new();
    deck.open_or_focus(DrawerTabId::Team);
    deck.open_or_focus(DrawerTabId::Steps);
    deck.open_or_focus(DrawerTabId::Diagnostics);
    assert!(deck.set_active(&DrawerTabId::Steps));
    assert!(deck.close(&DrawerTabId::Steps));
    assert_eq!(deck.active(), &DrawerTabId::Team);
}

#[gpui::test]
fn distinct_inspectors_survive_switching_and_fall_back_to_source(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "multi-inspector", true);
    panel.update(cx, |panel, cx| {
        for (id, title) in [
            ("sub-1", "Research Data"),
            ("sub-2", "Draft Slides"),
            ("sub-3", "Verify Numbers"),
        ] {
            panel.open_work_inspector(
                InspectedWork::Session {
                    id: id.into(),
                    title: title.into(),
                },
                cx,
            );
        }
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(
                drawer.drawer_deck.tabs(),
                &[
                    DrawerTabId::WorkInspector("sub-1".into()),
                    DrawerTabId::WorkInspector("sub-2".into()),
                    DrawerTabId::WorkInspector("sub-3".into()),
                ],
                "each inspector has an independent stable key"
            );
            assert_eq!(
                drawer.inspected_work,
                Some(InspectedWork::Session {
                    id: "sub-3".into(),
                    title: "Verify Numbers".into(),
                })
            );
        }
        panel.drawer.update(cx, |drawer, cx| {
            drawer.close_drawer_tab(
                &DrawerTabId::WorkInspector("sub-3".into()),
                cx,
            );
        });
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(
                drawer.drawer_deck.active(),
                &DrawerTabId::WorkInspector("sub-2".into())
            );
            assert_eq!(
                drawer.inspected_work,
                Some(InspectedWork::Session {
                    id: "sub-2".into(),
                    title: "Draft Slides".into()
                })
            );
        }
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn recent_files_require_success_and_clear_without_deleting_source(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "recent-files", true);
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("result.md");
    let path = file.to_string_lossy().into_owned();
    let missing = root.join("missing.md").to_string_lossy().into_owned();
    std::fs::write(&file, "# Result").unwrap();
    let drawer = panel.read_with(cx, |panel, _| panel.drawer.clone());
    drawer.update(cx, |drawer, cx| {
        drawer.open_drawer_file_preview(missing, cx);
        assert_eq!(drawer.recent_files.len(), 0);
    });
    cx.run_until_parked();
    drawer.update(cx, |drawer, cx| {
        assert_eq!(drawer.recent_files.len(), 0);
        drawer.open_drawer_file_preview(path.clone(), cx);
        drawer.reset_local();
    });
    cx.run_until_parked();
    drawer.read_with(cx, |drawer, _| assert_eq!(drawer.recent_files.len(), 0));
    for _ in 0..2 {
        drawer.update(cx, |drawer, cx| {
            drawer.open_drawer_file_preview(path.clone(), cx);
        });
        cx.run_until_parked();
        drawer.read_with(cx, |drawer, _| {
            assert_eq!(drawer.recent_files.len(), 1);
            assert_eq!(drawer.recent_files[0].0, path);
        });
    }
    drawer.update(cx, |drawer, cx| {
        drawer.close_drawer(cx);
        assert!(!drawer.is_open());
        assert!(drawer.toggle_deliverables_local(cx).0);
        assert_eq!(
            drawer.drawer_deck.active(),
            &DrawerTabId::FilePreview(file.clone())
        );
        drawer.open_drawer_tab(DrawerTabId::Blank, cx);
        drawer.clear_recent_files(cx);
        assert_eq!(drawer.recent_files.len(), 0);
        assert!(
            drawer
                .drawer_deck
                .contains(&DrawerTabId::FilePreview(file.clone()))
        );
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "# Result");
    drop(drawer);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- File Preview Unit Tests ---

#[test]
fn missing_and_binary_and_oversized_files_report_expected_notices() {
    assert!(matches!(
        load_file_preview("flowy-definitely-absent-98765.txt"),
        PreviewBody::Notice("chat.preview_missing")
    ));

    let bin_path = scratch("preview", "binary.dat");
    std::fs::write(&bin_path, [0u8, 1, 2, 3]).unwrap();
    assert!(matches!(
        load_file_preview(bin_path.to_str().unwrap()),
        PreviewBody::Notice("chat.preview_binary")
    ));
    let _ = std::fs::remove_file(bin_path);

    let big_path = scratch("preview", "big.txt");
    let data = vec![b'a'; (MAX_DRAWER_TEXT_BYTES + 1) as usize];
    std::fs::write(&big_path, data).unwrap();
    assert!(matches!(
        load_file_preview(big_path.to_str().unwrap()),
        PreviewBody::Notice("chat.preview_too_large")
    ));
    let _ = std::fs::remove_file(big_path);
}

#[test]
fn rich_formats_classify_markdown_csv_json_text_and_pdf() {
    let md_path = scratch("preview", "report.md");
    std::fs::write(&md_path, "# Title\n- item").unwrap();
    assert!(matches!(
        load_file_preview(md_path.to_str().unwrap()),
        PreviewBody::Markdown(ref s) if s.contains("# Title")
    ));
    let _ = std::fs::remove_file(md_path);

    let csv_path = scratch("preview", "metrics.csv");
    std::fs::write(&csv_path, "name,score\nalpha,99\n").unwrap();
    match load_file_preview(csv_path.to_str().unwrap()) {
        PreviewBody::Table { headers, rows, .. } => {
            assert_eq!(headers, vec!["name", "score"]);
            assert_eq!(rows, vec![vec!["alpha", "99"]]);
        }
        _ => panic!("expected csv table"),
    }
    let _ = std::fs::remove_file(csv_path);

    let json_path = scratch("preview", "config.json");
    std::fs::write(&json_path, r#"{"a":1,"b":"ok"}"#).unwrap();
    match load_file_preview(json_path.to_str().unwrap()) {
        PreviewBody::Code {
            language,
            formatted,
            ..
        } => {
            assert_eq!(language, "json");
            assert!(
                formatted
                    .as_deref()
                    .is_some_and(|s| s.contains("  \"a\": 1"))
            );
        }
        _ => panic!("expected code"),
    }
    let _ = std::fs::remove_file(json_path);

    let pdf_path = scratch("preview", "deck.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.4\n1 0 obj\n").unwrap();
    assert!(matches!(
        load_file_preview(pdf_path.to_str().unwrap()),
        PreviewBody::DocumentCard {
            kind: PaginatedDocumentKind::Pdf,
            ..
        }
    ));
    let _ = std::fs::remove_file(pdf_path);
}

// --- Execution Steps Unit Tests ---

#[test]
fn collect_step_turns_groups_by_user_pairs_tools_and_flags_errors() {
    let lines = vec![
        ChatLine::User {
            text: "Build release table".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Reasoning {
            text: "Inspect input files".into(),
            duration_secs: 2,
            live: false,
        },
        ChatLine::ToolCall {
            name: "read_file".into(),
            target: "/tmp/in.csv".into(),
            call_id: "c1".into(),
            running: true,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "rows: 10".into(),
            is_error: false,
        },
        ChatLine::FileChanges {
            files: vec![FileEntry {
                path: "/tmp/out.csv".into(),
                change: FileChangeKind::Add,
                added: 12,
                removed: 0,
                binary: false,
            }],
        },
        ChatLine::User {
            text: "Verify output".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Verification {
            report_id: "rep-2".into(),
            artifact_path: "/tmp/out.csv".into(),
            artifact_hash: "abc".into(),
            ok: false,
            issues: vec![VerificationIssue {
                code: "missing_total".into(),
                field: "total".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];

    let turns = collect_step_turns(&lines, &TurnStatus::Completed);
    assert_eq!(turns.len(), 2);
    assert!(!turns[0].has_error);
    assert_eq!(turns[0].file_count, 1);
    assert_eq!(turns[0].steps.len(), 3);
    assert!(matches!(
        &turns[0].steps[1].kind,
        StepKind::ToolCall {
            running: false,
            result: Some((false, out)),
            ..
        } if out == "rows: 10"
    ));
    assert!(turns[1].has_error);
    assert_eq!(turns[1].turn_number, 2);
    assert!(matches!(
        &turns[1].steps[0].kind,
        StepKind::Verification { ok: false, .. }
    ));
}

// --- Shell Width & External Open Unit Tests ---

#[test]
fn drawer_width_clamps_responsively_across_viewports_and_dock() {
    // 1280px window with 248px dock -> workspace_w = 1032px, available = 612px
    assert_eq!(compute_drawer_width(1032.0, 360.0), 360.0);
    assert_eq!(compute_drawer_width(1032.0, 620.0), 612.0);

    // 960px window with 248px dock -> workspace_w = 712px, available = 292px
    assert_eq!(compute_drawer_width(712.0, 620.0), 292.0);

    // 900px window with 248px dock -> workspace_w = 652px, available clamps to 280px
    assert_eq!(compute_drawer_width(652.0, 620.0), 280.0);

    // 960px window with dock hidden -> workspace_w = 960px, available = 540px
    assert_eq!(compute_drawer_width(960.0, 550.0), 540.0);

    // Unmeasured fallback (`0.0`) uses default drawer width
    assert_eq!(
        compute_drawer_width(0.0, 620.0),
        crate::drawer::DRAWER_DEFAULT_W
    );
}

#[test]
fn external_open_gate_blocks_executables_and_missing_files() {
    let safe = scratch("ext", "report.pdf");
    let script = scratch("ext", "payload.ps1");
    std::fs::write(&safe, b"%PDF-1.4").expect("write safe");
    std::fs::write(&script, b"Write-Host boom").expect("write script");

    assert!(crate::board_projection::can_open_file_externally(
        safe.to_str().expect("utf8")
    ));
    assert!(!crate::board_projection::can_open_file_externally(
        script.to_str().expect("utf8")
    ));
    assert!(!crate::board_projection::can_open_file_externally(
        "flowy-nonexistent-doc.pdf"
    ));

    let _ = std::fs::remove_file(safe);
    let _ = std::fs::remove_file(script);
}

#[test]
fn drawer_expand_restore_clamps_to_min_chat_width_including_900x640() {
    // 900x640 with 248px dock -> workspace_w = 652px; expanded clamps to 280px
    assert_eq!(
        compute_drawer_width_expanded(652.0, 360.0, true),
        crate::drawer::DRAWER_MIN_W
    );
    // 900x640 with dock hidden -> workspace_w = 900px; expanded = 480px so chat stays 420px
    let expanded_900_nodock = compute_drawer_width_expanded(900.0, 360.0, true);
    assert_eq!(expanded_900_nodock, 900.0 - MIN_CHAT_W);
    assert_eq!(compute_drawer_width_expanded(900.0, 360.0, false), 360.0);

    // 1280x720 with 248px dock -> workspace_w = 1032px; expanded = 612px, restored = 360px
    let expanded_1280 = compute_drawer_width_expanded(1032.0, 360.0, true);
    assert_eq!(expanded_1280, 1032.0 - MIN_CHAT_W);
    assert_eq!(compute_drawer_width_expanded(1032.0, 360.0, false), 360.0);

    // 1600x900 with 248px dock -> workspace_w = 1352px; caps at DRAWER_EXPANDED_MAX_W
    let expanded_1600 = compute_drawer_width_expanded(1352.0, 360.0, true);
    assert_eq!(expanded_1600, DRAWER_EXPANDED_MAX_W);
    assert!(1352.0 - expanded_1600 >= MIN_CHAT_W);
}

// --- Migrated GPUI Visual & Interaction Tests ---

#[gpui::test]
fn deliverables_drawer_resizes_via_prepaint_bounds(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "resize", true);
    panel.update(cx, |panel, cx| {
        panel.shell_nav.dock_visible = true;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            drawer.drawer_width = 620.0;
            cx.notify();
        });
        cx.notify();
    });

    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);
    let wide_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench bounds at 1280");
    assert!(
        (f32::from(wide_bounds.size.width) - 612.0).abs() < 2.0,
        "expected drawer ~612px at 1280px with dock, got {:?}",
        wide_bounds.size.width
    );

    let epoch_before_resize = cx.read_entity(&panel, |panel, cx| {
        panel.drawer.read(cx).drawer_width_spring_epoch
    });
    cx.simulate_resize(gpui::size(gpui::px(960.), gpui::px(720.)));
    let pending_after_resize = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx)
    });
    assert_ne!(
        cx.read_entity(&panel, |panel, cx| {
            panel.drawer.read(cx).drawer_width_spring_epoch
        }),
        epoch_before_resize,
        "live OS window resize must bump drawer_width_spring_epoch to snap immediately"
    );
    assert_eq!(
        pending_after_resize, 0,
        "live OS window resize must snap drawer width without spring lag callbacks"
    );
    let narrow_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench bounds at 960");
    assert!(
        (f32::from(narrow_bounds.size.width) - 292.0).abs() < 2.0,
        "expected clamped drawer ~292px immediately at 960px with dock, got {:?}",
        narrow_bounds.size.width
    );

    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);
    let restored_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench bounds restored to 1280");
    assert!(
        (f32::from(restored_bounds.size.width) - 612.0).abs() < 2.0,
        "expected drawer to restore ~612px at 1280px with dock, got {:?}",
        restored_bounds.size.width
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn narrow_900x640_drawer_opens_compact_on_frame_one_without_flash_or_inflation(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "narrow-900", true);
    panel.update(cx, |panel, cx| {
        panel.surface = StudioSurface::Chat;
        panel.shell_nav.dock_visible = true;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_width = 620.0;
            drawer.drawer_open = false;
            cx.notify();
        });
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("narrow-900".to_owned()),
                flowy_agent::ChatHistory {
                    rows: vec![ChatLine::Assistant {
                        text: format!(
                            "```\n{}\n```",
                            "wide_unbroken_token_".repeat(48)
                        ),
                        message_id: None,
                    }],
                    roles: vec![flowy_agent::ChatLineRole::PublicReply],
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        cx.notify();
    });

    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(640.)));
    draw_settled(cx);
    let measured_before =
        cx.read_entity(&panel, |panel, _| panel.workspace_width_px);
    assert!(
        (measured_before - 652.0).abs() < 2.0,
        "persistent workspace PrepaintBounds must measure ~652px before drawer opens, got {measured_before}"
    );

    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            cx.notify();
        });
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let frame1_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench bounds on frame 1");
    assert!(
        (f32::from(frame1_bounds.size.width) - 280.0).abs() < 2.0,
        "frame 1 at 900x640 must open at compact ~280px (no 520px flash), got {:?}",
        frame1_bounds.size.width
    );
    draw_settled(cx);
    let settled_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench settled bounds at 900x640");
    assert!(
        (f32::from(settled_bounds.size.width) - 280.0).abs() < 2.0,
        "drawer width must remain stably ~280px without feedback inflation, got {:?}",
        settled_bounds.size.width
    );
    assert!(
        settled_bounds.right() <= gpui::px(901.0),
        "settled drawer must stay inside 900px viewport: {settled_bounds:?}"
    );
    let measured_after =
        cx.read_entity(&panel, |panel, _| panel.workspace_width_px);
    assert!(
        (measured_after - 652.0).abs() < 2.0,
        "workspace width must not inflate past ~652px, got {measured_after}"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn coplanar_top_bars_align_at_44px_and_expand_restore_clamps_under_900x640(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "coplanar-expand", true);
    panel.update(cx, |panel, cx| {
        panel.surface = StudioSurface::Chat;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            drawer.drawer_width = 360.0;
            cx.notify();
        });
        cx.notify();
    });

    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);
    let studio_bar = cx
        .debug_bounds("studio-top-bar")
        .expect("studio-top-bar bounds");
    let drawer_bar = cx
        .debug_bounds("drawer-top-bar")
        .expect("drawer-top-bar bounds");
    assert!(
        (f32::from(studio_bar.origin.y) - f32::from(drawer_bar.origin.y)).abs()
            < 1.0,
        "studio-top-bar ({studio_bar:?}) and drawer-top-bar ({drawer_bar:?}) must be co-planar"
    );
    assert!(
        (f32::from(studio_bar.size.height) - flowy_ui::TOP_BAR_HEIGHT).abs()
            < 1.0,
        "studio-top-bar height must be 44px, got {:?}",
        studio_bar.size.height
    );
    assert!(
        (f32::from(drawer_bar.size.height) - flowy_ui::TOP_BAR_HEIGHT).abs()
            < 1.0,
        "drawer-top-bar height must be 44px, got {:?}",
        drawer_bar.size.height
    );

    panel.update(cx, |panel, cx| {
        panel
            .drawer
            .update(cx, WorkbenchDrawer::toggle_drawer_expanded);
    });
    draw_settled(cx);
    let expanded_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("expanded drawer bounds at 1280");
    assert!(
        (f32::from(expanded_bounds.size.width) - 612.0).abs() < 2.0,
        "expanded drawer at 1280px must reach ~612px, got {:?}",
        expanded_bounds.size.width
    );

    cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(640.)));
    draw_settled(cx);
    let clamped_900 = cx
        .debug_bounds("drawer-workbench")
        .expect("expanded drawer bounds at 900x640");
    assert!(
        (f32::from(clamped_900.size.width) - 280.0).abs() < 2.0,
        "expanded drawer at 900x640 must clamp to ~280px, got {:?}",
        clamped_900.size.width
    );
    assert!(
        clamped_900.right() <= gpui::px(901.0),
        "clamped expanded drawer must stay inside 900px viewport: {clamped_900:?}"
    );

    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    panel.update(cx, |panel, cx| {
        panel
            .drawer
            .update(cx, WorkbenchDrawer::toggle_drawer_expanded);
    });
    draw_settled(cx);
    let restored = cx
        .debug_bounds("drawer-workbench")
        .expect("restored drawer bounds at 1280");
    assert!(
        (f32::from(restored.size.width) - 360.0).abs() < 2.0,
        "restored drawer must return to preferred ~360px, got {:?}",
        restored.size.width
    );

    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.open_drawer_tab(DrawerTabId::Steps, cx);
        });
        assert_eq!(
            panel.drawer.read(cx).drawer_deck.active(),
            &DrawerTabId::Steps
        );

        panel.open_work_inspector(
            InspectedWork::Session {
                id: "child-work-1".into(),
                title: "Analyze Q3".into(),
            },
            cx,
        );
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(
                drawer.drawer_deck.active(),
                &DrawerTabId::WorkInspector("child-work-1".into())
            );
            assert!(drawer.inspected_work.is_some());
        }

        panel.drawer.update(cx, |drawer, cx| {
            drawer.close_drawer_tab(
                &DrawerTabId::WorkInspector("child-work-1".into()),
                cx,
            );
        });
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(drawer.drawer_deck.active(), &DrawerTabId::Steps);
            assert!(drawer.inspected_work.is_none());
        }

        panel.toggle_popover(ActivePopover::DrawerDiagCopy);
        assert_eq!(panel.active_popup_scope(), Some("drawer-diag-copy-menu"));
        assert!(panel.dismiss_overlay("drawer-diag-copy-menu", cx));
        assert_eq!(panel.active_popup_scope(), None);

        panel.reset_drawer(cx);
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(drawer.drawer_deck.tabs(), &[DrawerTabId::Blank]);
            assert!(!drawer.drawer_expanded);
        }
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_add_tab_trigger_anchors_to_plus_button_not_full_strip(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "add-tab-anchor", true);
    panel.update(cx, |panel, cx| {
        panel.surface = StudioSurface::Chat;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            drawer.drawer_expanded = true;
            drawer.open_drawer_tab(DrawerTabId::Steps, cx);
            drawer.open_drawer_tab(
                DrawerTabId::FilePreview(PathBuf::from("summary.md")),
                cx,
            );
            cx.notify();
        });
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);

    let drawer_bar = cx
        .debug_bounds("drawer-top-bar")
        .expect("drawer-top-bar bounds");
    let trigger = panel
        .read_with(cx, |panel, cx| {
            panel
                .ui
                .overlays
                .read(cx)
                .anchor_bounds("drawer-add-tab-trigger")
        })
        .expect("drawer-add-tab-trigger anchor must be measured");
    assert!(
        f32::from(trigger.size.width) <= 36.0
            && f32::from(trigger.size.width) >= 24.0,
        "drawer-add-tab-trigger must wrap strictly the '+' icon button (<= 36px), got {:?}",
        trigger.size.width
    );
    assert!(
        trigger.left() > drawer_bar.left() + gpui::px(80.),
        "drawer-add-tab-trigger must sit beside the '+' button, not at strip left edge: trigger={trigger:?} vs bar={drawer_bar:?}"
    );

    for _ in 0..2 {
        let anchor = panel
            .read_with(cx, |panel, cx| {
                panel
                    .ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("drawer-add-tab-trigger")
            })
            .expect("plus button");
        cx.simulate_click(anchor.center(), gpui::Modifiers::none());
        draw_settled(cx);
        panel.read_with(cx, |panel, cx| {
            let deck = &panel.drawer.read(cx).drawer_deck;
            assert_eq!(deck.active(), &DrawerTabId::Blank);
            assert_eq!(
                deck.tabs()
                    .iter()
                    .filter(|tab| **tab == DrawerTabId::Blank)
                    .count(),
                1
            );
        });
    }

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn blank_opens_collection_for_only_scoped_wal_or_failed_check(
    cx: &mut gpui::TestAppContext,
) {
    use flowy_studio_ports::UndoTargetSummary;
    let (panel, root, cx) = build_harness(cx, "drawer-only-recovery", false);
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
    let sid = panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.refresh_board_now(cx);
        panel.toggle_deliverables(cx);
        sid
    });
    draw_settled(cx);
    let drawer = panel.read_with(cx, |panel, _| panel.drawer.clone());
    let target = UndoTargetSummary::new("wal-only", "only.md", 1);
    drawer.update(cx, |drawer, cx| {
        drawer.set_session_undo_targets(
            Some("other-session".into()),
            vec![target.clone()],
            cx,
        );
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("drawer-all-results").is_none());
    drawer.update(cx, |drawer, cx| {
        drawer.set_session_undo_targets(Some(sid.clone()), vec![target], cx);
    });
    draw_settled(cx);
    let open_collection = |cx: &mut gpui::VisualTestContext| {
        assert!(cx.debug_bounds("drawer-wal-undo-0").is_none());
        assert!(cx.debug_bounds("deliverables-failed-banner").is_none());
        let button = cx
            .debug_bounds("drawer-all-results")
            .expect("collection entry");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        draw_settled(cx);
        drawer.read_with(cx, |drawer, _| {
            assert_eq!(drawer.drawer_deck.active(), &DrawerTabId::Deliverables);
            assert!(drawer.preview_state.file.is_none());
        });
    };
    open_collection(cx);
    assert!(cx.debug_bounds("drawer-wal-undo-0").is_some());
    assert!(cx.debug_bounds("deliverables-failed-banner").is_none());

    panel.update(cx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid.clone()),
                flowy_agent::ChatHistory {
                    rows: vec![ChatLine::Verification {
                        report_id: "only-failure".into(),
                        artifact_path: "failed.md".into(),
                        artifact_hash: "bad".into(),
                        ok: false,
                        issues: vec![VerificationIssue {
                            code: "formula_error".into(),
                            field: "B2".into(),
                        }],
                        semantic_hint: None,
                        override_used: false,
                        provenance_warnings: Vec::new(),
                        source_session_id: None,
                    }],
                    status: TurnStatus::Completed,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(feed.failed_verifications().len(), 1);
        });
        drawer.update(cx, |drawer, cx| {
            drawer.set_session_undo_targets(Some(sid), Vec::new(), cx);
            drawer.close_drawer_tab(&DrawerTabId::Deliverables, cx);
            assert_eq!(drawer.drawer_deck.active(), &DrawerTabId::Blank);
            assert_eq!(drawer.content_files(cx).len(), 0);
        });
    });
    draw_settled(cx);
    open_collection(cx);
    assert!(cx.debug_bounds("deliverables-failed-banner").is_some());
    assert!(cx.debug_bounds("drawer-wal-undo-0").is_none());
    drop(drawer);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn evicting_failed_file_preview_falls_back_and_loads_previous_preview(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "preview-evict-fallback", true);
    let work_dir = root.join("files");
    std::fs::create_dir_all(&work_dir).unwrap();
    let file_a = work_dir.join("alpha.md");
    let file_b = work_dir.join("beta.md");
    std::fs::write(&file_a, "# Alpha\nReady body.").unwrap();
    std::fs::write(&file_b, "# Beta\nFailing body.").unwrap();
    let a_str = file_a.to_string_lossy().into_owned();
    let b_str = file_b.to_string_lossy().into_owned();

    let entry_a = FileEntry {
        path: a_str.clone(),
        change: FileChangeKind::Add,
        added: 2,
        removed: 0,
        binary: false,
    };
    let entry_b = FileEntry {
        path: b_str.clone(),
        change: FileChangeKind::Add,
        added: 2,
        removed: 0,
        binary: false,
    };
    let verify_line = |id: &str, path: &str, ok: bool| ChatLine::Verification {
        report_id: id.into(),
        artifact_path: path.into(),
        artifact_hash: format!("hash-{id}"),
        ok,
        issues: Vec::new(),
        semantic_hint: None,
        override_used: false,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    };

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel
            .drawer
            .update(cx, |drawer, _| drawer.drawer_open = true);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        ChatLine::FileChanges {
                            files: vec![entry_a.clone(), entry_b.clone()],
                        },
                        verify_line("r-a", &a_str, true),
                        verify_line("r-b", &b_str, true),
                    ],
                    streaming: None,
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.set_preview_file(Some(a_str.clone()), cx);
        panel.set_preview_file(Some(b_str.clone()), cx);
    });
    cx.run_until_parked();

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.active_session_id().expect("active sid");
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        ChatLine::FileChanges {
                            files: vec![entry_a.clone(), entry_b.clone()],
                        },
                        verify_line("r-a", &a_str, true),
                        verify_line("r-b-fail", &b_str, false),
                    ],
                    streaming: None,
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        let epoch_before_evict = panel.drawer.read(cx).drawer_tab_epoch;
        panel.sync_drawer_files(cx);
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(
                drawer.drawer_tab_epoch, epoch_before_evict,
                "background eviction of a failed preview tab must not trigger a tab slide animation"
            );
            assert_eq!(panel.notice, Some("verify.card.failed"));
            assert_eq!(
                drawer.drawer_deck.active(),
                &DrawerTabId::FilePreview(file_a.clone()),
                "evicting active FilePreview(B) must fall back to FilePreview(A)"
            );
            assert_eq!(
                drawer.preview_state.file.as_deref(),
                Some(a_str.as_str()),
                "fallback FilePreview(A) must immediately start loading"
            );
        }
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            matches!(
                drawer.preview_state.body(),
                Some(PreviewBody::Markdown(_))
            ),
            "fallback FilePreview(A) must finish loading instead of stranding Loading: {:?}",
            drawer.preview_state.body()
        );
    });

    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.close_drawer_tab(
                &DrawerTabId::FilePreview(file_a.clone()),
                cx,
            );
        });
        panel.open_work_inspector(
            InspectedWork::Session {
                id: "child-fallback-1".into(),
                title: "Inspect Me".into(),
            },
            cx,
        );
        panel.set_preview_file(Some(a_str.clone()), cx);
        assert!(panel.drawer.read(cx).inspected_work.is_none());
        panel.set_preview_file(None, cx);
        {
            let drawer = panel.drawer.read(cx);
            assert_eq!(
                drawer.drawer_deck.active(),
                &DrawerTabId::WorkInspector("child-fallback-1".into())
            );
            assert!(
                drawer.inspected_work.is_some(),
                "set_preview_file(None) fallback to WorkInspector must restore inspected_work"
            );
        }
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- Wave 2 Regression Test 2: Content search without monitoring shortcuts ---

#[gpui::test]
fn blank_search_filters_deliverables_without_board_entry(
    cx: &mut gpui::TestAppContext,
) {
    assert!(deliverable_matches_query(
        "C:/work/Q3_Report.md",
        "Markdown",
        "q3"
    ));
    assert!(deliverable_matches_query(
        "C:/work/Q3_Report.md",
        "Markdown",
        "markdown"
    ));
    assert!(!deliverable_matches_query(
        "C:/work/Q3_Report.md",
        "Markdown",
        "invoice"
    ));

    let (panel, root, cx) = build_harness(cx, "hub-search-board", true);
    let work_dir = root.join("files");
    std::fs::create_dir_all(&work_dir).unwrap();
    let alpha = work_dir.join("alpha.md");
    std::fs::write(&alpha, "# Alpha").unwrap();
    let alpha_str = alpha.to_string_lossy().into_owned();

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            cx.notify();
        });
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    rows: vec![ChatLine::FileChanges {
                        files: vec![FileEntry {
                            path: alpha_str.clone(),
                            change: FileChangeKind::Add,
                            added: 1,
                            removed: 0,
                            binary: false,
                        }],
                    }],
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        cx.notify();
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);

    // Blank mounts content search and team navigation.
    assert!(cx.debug_bounds("drawer-team-open").is_some());
    assert!(
        cx.debug_bounds("drawer-hub-search").is_some(),
        "Hub must mount live SearchField"
    );
    assert!(
        cx.debug_bounds("drawer-hub-open-board").is_none(),
        "Blank must omit the board launcher"
    );

    // Typing a live search query hides Quick Launcher and filters items; reset clears it.
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.drawer.update(cx, |drawer, cx| {
                drawer.drawer_search.update(cx, |input, cx| {
                    input.set_value("alpha", window, cx);
                });
                cx.notify();
            });
            cx.notify();
        });
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.drawer.read(cx).drawer_search_query(cx), "alpha");
    });
    assert!(
        cx.debug_bounds("drawer-hub-open-board").is_none(),
        "Quick Launcher hides cleanly while filtering search results"
    );
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.drawer.update(cx, |drawer, cx| {
                drawer.clear_drawer_search(window, cx);
            });
        });
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.drawer.read(cx).drawer_search_query(cx), "");
    });
    assert!(cx.debug_bounds("drawer-hub-open-board").is_none());

    // Non-Hub tabs (`Steps`, `FilePreview`, `WorkInspector`) must NEVER render a duplicate Board button.
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.open_drawer_tab(DrawerTabId::Steps, cx);
        });
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("drawer-hub-open-board").is_none());

    panel.update(cx, |panel, cx| {
        panel.set_preview_file(Some(alpha_str.clone()), cx);
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("drawer-hub-open-board").is_none());

    panel.update(cx, |panel, cx| {
        panel.open_work_inspector(
            InspectedWork::Session {
                id: "w-single-board".into(),
                title: "Sub Work".into(),
            },
            cx,
        );
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("drawer-hub-open-board").is_none());

    // Resetting drawer clears search cleanly (covers session change & sign-out).
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.drawer.update(cx, |drawer, cx| {
                drawer.drawer_search.update(cx, |input, cx| {
                    input.set_value("stale-query", window, cx);
                });
            });
            panel.reset_drawer(cx);
            assert_eq!(panel.drawer.read(cx).drawer_search_query(cx), "");
        });
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .drawer_search
                .read(cx)
                .value()
                .as_ref(),
            ""
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- Wave 2 Regression Test 3: MissingOrMoved Hostile Deliverable Test ---

#[gpui::test]
fn missing_or_moved_deliverable_reports_missing_blocks_external_open_keeps_reveal(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "missing-deliverable", true);
    let work_dir = root.join("files");
    std::fs::create_dir_all(&work_dir).unwrap();
    let pdf = work_dir.join("moved-report.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
    let pdf_str = pdf.to_string_lossy().into_owned();

    let available = probe_file_index_status(&pdf_str);
    assert!(matches!(available, FileIndexStatus::Available { len: 9 }));
    assert!(can_open_deliverable_externally(&pdf_str, Some(available)));

    // Delete file to simulate external move/delete after agent delivery.
    std::fs::remove_file(&pdf).unwrap();
    let missing = probe_file_index_status(&pdf_str);
    assert_eq!(missing, FileIndexStatus::MissingOrMoved);
    assert!(!can_open_deliverable_externally(&pdf_str, Some(missing)));

    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    cx.run_until_parked();

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        ChatLine::User {
                            text: "Generate report".into(),
                            message_id: None,
                            submission: None,
                        },
                        ChatLine::FileChanges {
                            files: vec![FileEntry {
                                path: pdf_str.clone(),
                                change: FileChangeKind::Add,
                                added: 1,
                                removed: 0,
                                binary: true,
                            }],
                        },
                    ],
                    streaming: None,
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.toggle_deliverables(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let key = crate::ports::canonical_path_key(&pdf_str);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel.drawer.read(cx).deliverable_statuses.get(&key).copied(),
            Some(FileIndexStatus::MissingOrMoved),
            "background metadata probe must classify deleted file as MissingOrMoved"
        );
    });
    assert!(
        cx.debug_bounds("deliverable-reveal-0").is_some(),
        "MissingOrMoved deliverable must keep reveal-folder action"
    );
    assert!(
        cx.debug_bounds("deliverable-external-0").is_none(),
        "MissingOrMoved deliverable must disable external-open action"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- Wave 2 Regression Test 4: PreviewState Fingerprint Reload ---

#[gpui::test]
fn preview_fingerprint_reloads_on_disk_edit_and_detects_deletion(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "preview-fingerprint", true);
    let work_dir = root.join("files");
    std::fs::create_dir_all(&work_dir).unwrap();
    let doc = work_dir.join("live-notes.md");
    std::fs::write(&doc, "# V1\nInitial content.").unwrap();
    let doc_str = doc.to_string_lossy().into_owned();

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel
            .drawer
            .update(cx, |drawer, _| drawer.drawer_open = true);
        panel.set_preview_file(Some(doc_str.clone()), cx);
    });
    cx.run_until_parked();

    let fp_v1 = panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(matches!(
            drawer.preview_state.body(),
            Some(PreviewBody::Markdown(text)) if text.contains("Initial content.")
        ));
        drawer
            .preview_state
            .fingerprint
            .expect("loaded preview must store (modified, len) fingerprint")
    });
    assert_eq!(fp_v1.1, 21);

    // Edit file on disk (different length guarantees distinct fingerprint).
    std::fs::write(&doc, "# V2\nUpdated content after agent edit.").unwrap();
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.open_drawer_tab(DrawerTabId::Blank, cx);
            drawer
                .select_drawer_tab(&DrawerTabId::FilePreview(doc.clone()), cx);
        });
    });
    cx.run_until_parked();

    let fp_v2 = panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(matches!(
            drawer.preview_state.body(),
            Some(PreviewBody::Markdown(text))
                if text.contains("Updated content after agent edit.")
        ));
        drawer
            .preview_state
            .fingerprint
            .expect("reloaded preview must update fingerprint")
    });
    assert_ne!(fp_v2.1, fp_v1.1);

    // Edit again and verify `sync_drawer_files` reloads without bumping `drawer_tab_epoch`.
    let epoch_before = cx.read_entity(&panel, |panel, cx| {
        panel.drawer.read(cx).drawer_tab_epoch
    });
    std::fs::write(&doc, "# V3\nLive background refresh reloaded cleanly!")
        .unwrap();
    panel.update(cx, |panel, cx| {
        panel.sync_drawer_files(cx);
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert_eq!(drawer.drawer_tab_epoch, epoch_before);
        assert!(matches!(
            drawer.preview_state.body(),
            Some(PreviewBody::Markdown(text))
                if text.contains("Live background refresh reloaded cleanly!")
        ));
    });

    // Delete file on disk -> `sync_drawer_files` transitions to `chat.preview_missing`.
    std::fs::remove_file(&doc).unwrap();
    panel.update(cx, |panel, cx| {
        panel.sync_drawer_files(cx);
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(matches!(
            drawer.preview_state.body(),
            Some(PreviewBody::Notice("chat.preview_missing"))
        ));
        assert!(drawer.preview_state.fingerprint.is_none());
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- Wave 2 Regression Test 5: 2-Level Nested Collapsible Reveal ---

struct StepsCollapsibleHarness {
    running: bool,
    panel: gpui::Entity<StudioPanel>,
    session_id: String,
    lines: Vec<ChatLine>,
}

impl gpui::Render for StepsCollapsibleHarness {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        let drawer = self.panel.read(cx).drawer.clone();
        let body = drawer.update(cx, |drawer, cx| {
            drawer.structured_steps_view(
                &self.session_id,
                &self.lines,
                self.running,
                window,
                cx,
            )
        });
        gpui::div().size_full().children(body)
    }
}

#[gpui::test]
fn nested_two_level_collapsible_reveal_expands_collapses_and_unmounts_when_settled(
    cx: &mut gpui::TestAppContext,
) {
    let root = crate::test_support::temp_test_path(
        "flowy-deliverables-nested-collapsible",
    );
    let store_root = root.clone();
    let sid = "nested-steps-session".to_owned();
    let lines = vec![
        ChatLine::User {
            text: "First turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "list_dir".into(),
            target: "/work".into(),
            call_id: "c0".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "first output".into(),
            is_error: false,
        },
        ChatLine::User {
            text: "Second turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "read_file".into(),
            target: "/work/report.md".into(),
            call_id: "c1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "detailed second-turn tool output payload".into(),
            is_error: false,
        },
    ];
    let sid_clone = sid.clone();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let ui = flowy_ui::UiContext::new(
            flowy_ui::ThemeOptions::default(),
            false,
            cx,
        );
        let panel = cx.new(|cx| {
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        StepsCollapsibleHarness {
            running: true,
            panel,
            session_id: sid_clone,
            lines: Vec::new(),
        }
    });
    let panel = cx.read_entity(&harness, |h, _| h.panel.clone());
    cx.simulate_resize(gpui::size(gpui::px(600.), gpui::px(720.)));
    draw_settled(cx);

    assert!(cx.debug_bounds("drawer-steps-waiting").is_some());
    harness.update(cx, |h, cx| {
        h.running = false;
        cx.notify();
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("drawer-steps-waiting").is_none());
    harness.update(cx, |h, cx| {
        h.lines = lines;
        cx.notify();
    });
    draw_settled(cx);

    // Historical turn 0 starts collapsed & settled -> strictly O(1) lazy skip.
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(!drawer.should_mount_step_turn_body(
            &sid,
            0,
            false,
            flowy_ui::MotionPolicy::Full,
        ));
        assert!(drawer.should_mount_step_turn_body(
            &sid,
            1,
            true,
            flowy_ui::MotionPolicy::Full,
        ));
        assert!(!drawer.should_mount_step_item_detail(
            "t1-s0",
            false,
            flowy_ui::MotionPolicy::Full,
        ));
    });

    // Latest turn (turn_ix = 1) starts expanded, nested tool item `t1-s0` starts collapsed.
    assert!(
        cx.debug_bounds("step-copy-t1-s0").is_none(),
        "collapsed nested step detail must unmount its copy button completely"
    );

    // Expand nested tool step (level 2).
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_item("t1-s0".into(), cx);
        });
    });
    draw_settled(cx);
    assert!(
        cx.debug_bounds("step-copy-t1-s0").is_some(),
        "expanded nested step detail must mount its copy button"
    );

    // Collapse nested tool step (level 2) -> arms smooth collapse guard, unmounts
    // when settled, and clears closing guard after settle so subsequent frames stay O(1).
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_item("t1-s0".into(), cx);
            assert_eq!(
                drawer.steps_drawer.closing_item.as_deref(),
                Some("t1-s0")
            );
            assert!(drawer.should_mount_step_item_detail(
                "t1-s0",
                false,
                flowy_ui::MotionPolicy::Full,
            ));
            assert!(!drawer.should_mount_step_item_detail(
                "t1-s0",
                false,
                flowy_ui::MotionPolicy::Reduced,
            ));
        });
    });
    draw_settled(cx);
    assert!(
        cx.debug_bounds("step-copy-t1-s0").is_none(),
        "re-collapsed nested step must unmount its children when settled"
    );
    cx.executor().advance_clock(crate::motion::SLOW * 3);
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.steps_drawer.closing_item.is_none(),
            "closing_step_item guard must auto-clear after collapse settles"
        );
        assert!(!drawer.should_mount_step_item_detail(
            "t1-s0",
            false,
            flowy_ui::MotionPolicy::Full,
        ));
    });

    // Re-expand level 2, then collapse outer turn card (level 1) -> entire subtree unmounts.
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_item("t1-s0".into(), cx);
        });
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("step-copy-t1-s0").is_some());

    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_turn(&sid, 1, true, cx);
            assert_eq!(
                drawer.steps_drawer.closing_turn,
                Some((sid.clone(), 1))
            );
            assert!(drawer.should_mount_step_turn_body(
                &sid,
                1,
                false,
                flowy_ui::MotionPolicy::Full,
            ));
        });
    });
    draw_settled(cx);
    assert!(
        cx.debug_bounds("step-copy-t1-s0").is_none(),
        "collapsing outer turn card must unmount nested step children cleanly"
    );
    cx.executor().advance_clock(crate::motion::SLOW * 3);
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.steps_drawer.closing_turn.is_none(),
            "closing_step_turn guard must auto-clear after collapse settles"
        );
        assert!(!drawer.should_mount_step_turn_body(
            &sid,
            1,
            false,
            flowy_ui::MotionPolicy::Full,
        ));
    });

    drop(panel);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn twenty_historical_step_turns_render_lazily_and_reset_clears_closing_guards(
    cx: &mut gpui::TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-deliverables-lazy-20-turns");
    let store_root = root.clone();
    let sid = "lazy-20-turns-session".to_owned();
    let lines = bench_history_rows(20);
    let turns = collect_step_turns(&lines, &TurnStatus::Completed);
    assert_eq!(turns.len(), 20);
    let sid_clone = sid.clone();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let ui = flowy_ui::UiContext::new(
            flowy_ui::ThemeOptions::default(),
            false,
            cx,
        );
        let panel = cx.new(|cx| {
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        StepsCollapsibleHarness {
            running: false,
            panel,
            session_id: sid_clone,
            lines,
        }
    });
    let panel = cx.read_entity(&harness, |h, _| h.panel.clone());
    cx.simulate_resize(gpui::size(gpui::px(600.), gpui::px(720.)));
    draw_settled(cx);

    // 19 collapsed historical turns stay O(1) unmounted; only turn 19 mounts.
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        let mounted = turns
            .iter()
            .filter(|turn| {
                let is_latest = turn.turn_ix + 1 == turns.len();
                drawer.should_mount_step_turn_body(
                    &sid,
                    turn.turn_ix,
                    is_latest,
                    flowy_ui::MotionPolicy::Full,
                )
            })
            .count();
        assert_eq!(
            mounted, 1,
            "19 collapsed historical turns must skip body mounting (O(1))"
        );
        assert!(drawer.steps_drawer.closing_turn.is_none());
        assert!(drawer.steps_drawer.closing_item.is_none());
    });

    // Session reset cancels any armed closing guards immediately.
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_item("t19-s0".into(), cx);
            drawer.toggle_step_item("t19-s0".into(), cx);
            drawer.toggle_step_turn(&sid, 19, true, cx);
            assert!(drawer.steps_drawer.closing_item.is_some());
            assert!(drawer.steps_drawer.closing_turn.is_some());
        });
        panel.reset_drawer(cx);
        let drawer = panel.drawer.read(cx);
        assert!(drawer.steps_drawer.closing_item.is_none());
        assert!(drawer.steps_drawer.closing_turn.is_none());
    });

    drop(panel);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn historical_turn_and_step_item_preserve_spring_glide_across_lazy_unmount(
    cx: &mut gpui::TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-deliverables-lazy-glide");
    let store_root = root.clone();
    let sid = "lazy-glide-session".to_owned();
    let lines = vec![
        ChatLine::User {
            text: "Historical turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "list_dir".into(),
            target: "/work/docs".into(),
            call_id: "c0".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "historical turn tool output payload".into(),
            is_error: false,
        },
        ChatLine::User {
            text: "Latest turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "read_file".into(),
            target: "/work/report.md".into(),
            call_id: "c1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "latest turn detailed tool output payload for nested glide"
                .into(),
            is_error: false,
        },
    ];
    let sid_clone = sid.clone();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let ui = flowy_ui::UiContext::new(
            flowy_ui::ThemeOptions::default(),
            false,
            cx,
        );
        let panel = cx.new(|cx| {
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        StepsCollapsibleHarness {
            running: false,
            panel,
            session_id: sid_clone,
            lines,
        }
    });
    let panel = cx.read_entity(&harness, |h, _| h.panel.clone());
    cx.simulate_resize(gpui::size(gpui::px(600.), gpui::px(720.)));
    draw_settled(cx);

    // Collapsed historical turn 0 starts settled at 0px with 0 pending frames and lazy O(1) body.
    assert_eq!(
        f32::from(
            cx.debug_bounds("step-turn-reveal-0")
                .expect("turn 0 reveal shell")
                .size
                .height
        ),
        0.0
    );
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
    panel.read_with(cx, |panel, cx| {
        assert!(!panel.drawer.read(cx).should_mount_step_turn_body(
            &sid,
            0,
            false,
            flowy_ui::MotionPolicy::Full,
        ));
    });

    // 1. Expanding collapsed historical turn 0 glides smoothly from 0 (0 < mid_h < settled_h).
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_turn(&sid, 0, false, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(crate::motion::FAST / 4);
    assert!(
        cx.update(gpui::Window::simulate_next_frame) > 0,
        "expanding historical turn 0 must schedule spring glide frames"
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let mid_turn0_h = f32::from(
        cx.debug_bounds("step-turn-reveal-0")
            .expect("turn 0 mid-flight bounds")
            .size
            .height,
    );
    draw_settled(cx);
    let settled_turn0_h = f32::from(
        cx.debug_bounds("step-turn-reveal-0")
            .expect("turn 0 settled bounds")
            .size
            .height,
    );
    assert!(
        mid_turn0_h > 0.0 && mid_turn0_h < settled_turn0_h,
        "historical turn 0 must glide mid-flight (0 < {mid_turn0_h} < {settled_turn0_h})"
    );

    // 2. Expanding collapsed nested step item `t1-s0` glides smoothly from 0.
    assert_eq!(
        f32::from(
            cx.debug_bounds("step-detail-reveal-t1-s0")
                .expect("step t1-s0 reveal shell")
                .size
                .height
        ),
        0.0
    );
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_item("t1-s0".into(), cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(crate::motion::FAST / 4);
    assert!(
        cx.update(gpui::Window::simulate_next_frame) > 0,
        "expanding collapsed step item must schedule spring glide frames"
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let mid_item_h = f32::from(
        cx.debug_bounds("step-detail-reveal-t1-s0")
            .expect("step t1-s0 mid-flight bounds")
            .size
            .height,
    );
    draw_settled(cx);
    let settled_item_h = f32::from(
        cx.debug_bounds("step-detail-reveal-t1-s0")
            .expect("step t1-s0 settled bounds")
            .size
            .height,
    );
    assert!(
        mid_item_h > 0.0 && mid_item_h < settled_item_h,
        "nested step item must glide mid-flight (0 < {mid_item_h} < {settled_item_h})"
    );

    // 3. Collapse turn 0, wait past `SLOW * 2` so closing guard expires (lazy O(1)),
    //    then re-expand: spring state persists at 0.0 so re-expand STILL glides smoothly.
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_turn(&sid, 0, true, cx);
        });
    });
    draw_settled(cx);
    cx.executor().advance_clock(crate::motion::SLOW * 3);
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(drawer.steps_drawer.closing_turn.is_none());
        assert!(!drawer.should_mount_step_turn_body(
            &sid,
            0,
            false,
            flowy_ui::MotionPolicy::Full,
        ));
    });

    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_turn(&sid, 0, false, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(crate::motion::FAST / 4);
    assert!(
        cx.update(gpui::Window::simulate_next_frame) > 0,
        "re-expanding turn 0 after >640ms lazy unmount must still glide via persisted spring"
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let reexpand_mid_h = f32::from(
        cx.debug_bounds("step-turn-reveal-0")
            .expect("turn 0 re-expand mid-flight bounds")
            .size
            .height,
    );
    draw_settled(cx);
    let reexpand_settled_h = f32::from(
        cx.debug_bounds("step-turn-reveal-0")
            .expect("turn 0 re-expand settled bounds")
            .size
            .height,
    );
    assert!(
        reexpand_mid_h > 0.0 && reexpand_mid_h < reexpand_settled_h,
        "re-expanding turn 0 after lazy unmount must glide (0 < {reexpand_mid_h} < {reexpand_settled_h})"
    );

    // 4. Under MotionPolicy::Reduced, expanding snaps immediately on frame 1 with 0 pending frames.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_turn(&sid, 0, true, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        f32::from(
            cx.debug_bounds("step-turn-reveal-0")
                .expect("turn 0 reduced collapsed")
                .size
                .height
        ),
        0.0
    );
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_step_turn(&sid, 0, false, cx);
        });
    });
    let reduced_pending = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx)
    });
    let reduced_h = f32::from(
        cx.debug_bounds("step-turn-reveal-0")
            .expect("turn 0 reduced expanded")
            .size
            .height,
    );
    assert_eq!(reduced_pending, 0);
    assert!(
        (reduced_h - reexpand_settled_h).abs() < 1.0,
        "MotionPolicy::Reduced must snap to full height {reexpand_settled_h} on frame 1, got {reduced_h}"
    );

    drop(panel);
    drop(harness);
    let _ = std::fs::remove_dir_all(root);
}

// --- Wave 2 Regression Test 6: drawer_tab_epoch Invariance & Reduced Motion Snap ---

#[gpui::test]
fn drawer_tab_epoch_stays_invariant_across_three_sync_refreshes_and_reduced_motion_snaps(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "epoch-reduced-motion", true);
    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            drawer.drawer_width = 360.0;
            drawer.open_drawer_tab(DrawerTabId::Steps, cx);
        });
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);

    let initial_epoch = cx.read_entity(&panel, |panel, cx| {
        panel.drawer.read(cx).drawer_tab_epoch
    });
    assert_eq!(initial_epoch, 1, "one genuine tab switch sets epoch = 1");

    // Run 3 consecutive background `sync_drawer_files` calls: epoch stays invariant
    // and ZERO animation callbacks are scheduled.
    for _ in 0..3 {
        panel.update(cx, |panel, cx| {
            panel.sync_drawer_files(cx);
        });
        cx.run_until_parked();
        let pending = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx)
        });
        assert_eq!(
            cx.read_entity(&panel, |panel, cx| {
                panel.drawer.read(cx).drawer_tab_epoch
            }),
            initial_epoch,
            "background sync_drawer_files must not bump drawer_tab_epoch"
        );
        assert_eq!(
            pending, 0,
            "background sync_drawer_files must schedule 0 animation callbacks"
        );
    }

    // Under MotionPolicy::Reduced (`set_reduce_motion(true)`), expanding the drawer
    // snaps to the exact target width on frame 1 with 0 spring callbacks.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    panel.update(cx, |panel, cx| {
        panel
            .drawer
            .update(cx, WorkbenchDrawer::toggle_drawer_expanded);
    });
    let reduced_callbacks = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.simulate_next_frame(cx)
    });
    let snapped_bounds = cx
        .debug_bounds("drawer-workbench")
        .expect("drawer-workbench bounds under reduced motion");
    assert!(
        (f32::from(snapped_bounds.size.width) - 612.0).abs() < 2.0,
        "MotionPolicy::Reduced must snap width to ~612px on frame 1, got {:?}",
        snapped_bounds.size.width
    );
    assert_eq!(
        reduced_callbacks, 0,
        "MotionPolicy::Reduced expand must schedule 0 spring callbacks"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- V2 Regression Test: Diagnostics Tab, Content-only Blank, Cache Invariant & Redacted Copy ---

#[gpui::test]
fn diagnostics_tab_reuses_single_slot_clears_cache_when_closed_and_blank_omits_context_row(
    cx: &mut gpui::TestAppContext,
) {
    let mut deck = DrawerTabDeck::new();
    deck.open_or_focus(DrawerTabId::Diagnostics);
    deck.open_or_focus(DrawerTabId::Diagnostics);
    assert_eq!(
        deck.tabs(),
        &[DrawerTabId::Diagnostics],
        "Diagnostics must stay a single deduplicated slot"
    );
    assert!(deck.close(&DrawerTabId::Diagnostics));
    assert_eq!(deck.tabs(), &[DrawerTabId::Blank]);

    let (panel, root, cx) = build_harness(cx, "v2-diagnostics-hub", true);
    let sid = panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.status = TurnStatus::Error {
            message: "upstream failed Bearer sk-live-diagsecret999".into(),
        };
        panel.refresh_board_snapshot(cx);
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            cx.notify();
        });
        cx.notify();
        sid
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);

    // Blank is content-only.
    assert!(
        cx.debug_bounds("drawer-hub-context-row").is_none(),
        "Blank omits context diagnostics"
    );
    assert!(
        cx.debug_bounds("drawer-hub-open-board").is_none(),
        "Blank omits the board launcher"
    );
    panel.read_with(cx, |panel, _| {
        assert!(
            panel.diagnostics_cache.cached_diagnostics.is_none(),
            "cached_diagnostics must stay None while on Hub tab"
        );
        assert!(
            panel
                .diagnostics_cache
                .cached_active_context_reports
                .as_ref()
                .is_some_and(|(s, list)| s == &sid && !list.is_empty()),
            "dirty-cached active context reports must populate outside render"
        );
    });

    // Open Diagnostics on Context via handle_inspect -> renders Context pane + single header.
    panel.update(cx, |panel, cx| {
        panel.handle_inspect(
            crate::ports::InspectRequest::Diagnostics {
                session_id: Some(sid.clone()),
                sub_view: crate::ports::DiagnosticsSubView::Context,
                filter: None,
                focus: None,
            },
            cx,
        );
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("drawer-diag-header").is_some());
    assert!(cx.debug_bounds("drawer-diag-ctx-body").is_some());
    assert!(
        cx.debug_bounds("drawer-hub-open-board").is_none(),
        "Diagnostics tab must never render a duplicate Progress Board button"
    );

    // Switch to Calls + WarnAndError -> cached_diagnostics populated, JSONL & summary redacted.
    panel.update(cx, |panel, cx| {
        panel.status = TurnStatus::Error {
            message: "upstream failed Bearer sk-live-diagsecret999".into(),
        };
        panel.trace_filter = crate::ports::TraceFilter::WarnAndError;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_diagnostics_sub_view(
                crate::ports::DiagnosticsSubView::Calls,
                cx,
            );
        });
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.copy_diagnostics_filtered_jsonl(cx);
        });
    });
    let jsonl_clip = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("filtered JSONL copied");
    assert!(jsonl_clip.contains("[REDACTED]"), "{jsonl_clip}");
    assert!(
        !jsonl_clip.contains("sk-live-diagsecret999"),
        "{jsonl_clip}"
    );

    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.copy_diagnostics_summary_bundle(cx);
        });
    });
    let summary_clip = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("diagnostic summary copied");
    assert!(summary_clip.contains("Flowy Diagnostics Summary"));
    assert!(summary_clip.contains("[REDACTED]"));
    assert!(!summary_clip.contains("sk-live-diagsecret999"));

    // Lazy single-row span copy looks up span by id without render-time allocation.
    panel.update(cx, |panel, cx| {
        let span_id = panel
            .diagnostics_cache
            .cached_diagnostics
            .as_ref()
            .and_then(|(_, spans)| spans.first().map(|s| s.span_id.clone()))
            .expect("error span present");
        panel.drawer.update(cx, |drawer, cx| {
            drawer.copy_diagnostics_span(span_id, cx);
        });
    });
    let row_clip = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("single diagnostic span copied");
    assert!(row_clip.contains("[REDACTED]"), "{row_clip}");
    assert!(!row_clip.contains("sk-live-diagsecret999"), "{row_clip}");

    // Switching back to Hub OR closing Diagnostics OR closing drawer clears cached_diagnostics.
    panel.update(cx, |panel, cx| {
        assert!(panel.diagnostics_cache.cached_diagnostics.is_some());
        panel.drawer.update(cx, |drawer, cx| {
            drawer.open_drawer_tab(DrawerTabId::Blank, cx);
        });
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(
            panel.diagnostics_cache.cached_diagnostics.is_none(),
            "leaving Diagnostics tab must free cached_diagnostics"
        );
        panel.drawer.update(cx, |drawer, cx| {
            drawer.select_drawer_tab(&DrawerTabId::Diagnostics, cx);
        });
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(panel.diagnostics_cache.cached_diagnostics.is_some());
        panel.drawer.update(cx, |drawer, cx| {
            drawer.close_drawer_tab(&DrawerTabId::Diagnostics, cx);
        });
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        assert!(
            panel.diagnostics_cache.cached_diagnostics.is_none(),
            "closing Diagnostics tab must free cached_diagnostics"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- Manual Benchmarks (preserved from steps.rs) ---

fn bench_history_rows(turn_count: usize) -> Vec<ChatLine> {
    let mut rows = Vec::with_capacity(turn_count * 8 + 4);
    for t in 0..turn_count {
        rows.push(ChatLine::User {
            text: format!("Build deliverable iteration {t}"),
            message_id: None,
            submission: None,
        });
        rows.push(ChatLine::Reasoning {
            text: format!("Evaluating steps for turn {t}"),
            duration_secs: 2,
            live: false,
        });
        rows.push(ChatLine::ToolCall {
            name: "read_file".into(),
            target: format!("/workspace/inputs/data_{t}.csv"),
            call_id: format!("call-{t}-a"),
            running: false,
        });
        rows.push(ChatLine::ToolResult {
            call_id: String::new(),
            text: format!("loaded 120 rows from data_{t}.csv"),
            is_error: false,
        });
        if t % 2 == 0 {
            let path = format!("/workspace/outputs/report_{t}.pptx");
            rows.push(ChatLine::FileChanges {
                files: vec![FileEntry {
                    path: path.clone(),
                    change: FileChangeKind::Update,
                    added: 24,
                    removed: 6,
                    binary: false,
                }],
            });
            rows.push(ChatLine::Verification {
                report_id: format!("rep-{t}"),
                artifact_path: path,
                artifact_hash: format!("hash-{t:08x}"),
                ok: t % 10 != 8,
                issues: if t % 10 == 8 {
                    vec![VerificationIssue {
                        code: "missing_total".into(),
                        field: "Sheet1!B2".into(),
                    }]
                } else {
                    Vec::new()
                },
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: Some(format!("worker-{}", t % 4)),
            });
        }
        if t % 5 == 0 {
            rows.push(ChatLine::Artifact {
                artifact_id: format!("art-{t}"),
            });
        }
        rows.push(ChatLine::Assistant {
            text: format!(
                "### Turn {t} Summary\n\n- Processed **120** rows.\n\n```json\n{{\"turn\": {t}, \"status\": \"ok\"}}\n```"
            ),
            message_id: None,
        });
    }
    rows.push(ChatLine::User {
        text: "Stream live update now".into(),
        message_id: None,
        submission: None,
    });
    rows.push(ChatLine::Assistant {
        text: "Streaming initial prefix".into(),
        message_id: None,
    });
    rows
}

fn summarize_us(samples: &mut [u128]) -> (u128, u128, u128, u128) {
    samples.sort_unstable();
    let len = samples.len().max(1);
    let p50 = samples[len / 2];
    let p95 = samples[(len * 95) / 100];
    let max = samples[len - 1];
    let avg = samples.iter().sum::<u128>() / (len as u128);
    (avg, p50, p95, max)
}

#[test]
#[ignore = "manual A2 drawer steps benchmark"]
fn bench_a2_collect_step_turns_50_turns() {
    let rows = bench_history_rows(50);
    let mut samples = Vec::with_capacity(100);
    let mut total_turns = 0;
    for _ in 0..100 {
        let start = std::time::Instant::now();
        let turns = collect_step_turns(&rows, &TurnStatus::Running);
        samples.push(start.elapsed().as_micros());
        total_turns = turns.len();
    }
    let (avg, p50, p95, max) = summarize_us(&mut samples);
    eprintln!(
        "A2_BENCH collect_step_turns: rows={} turns={total_turns} iters=100 avg_us={avg} p50_us={p50} p95_us={p95} max_us={max}",
        rows.len()
    );
    assert_eq!(total_turns, 51);
}

#[gpui::test]
#[ignore = "manual A2 streaming feed sync benchmark"]
fn bench_a2_streaming_feed_sync_50_turns(cx: &mut gpui::TestAppContext) {
    use crate::feed::ChatFeed;
    use flowy_agent::ChatHistory;
    use flowy_i18n::I18n;
    use flowy_ui::{ThemeOptions, UiContext};

    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("bench".into()), cx)
    });
    let mut rows = bench_history_rows(50);
    let stream_ix = rows.len() - 1;
    let cold_start = std::time::Instant::now();
    feed.update(cx, |feed, cx| {
        feed.sync_history(
            Some("bench".into()),
            ChatHistory {
                pending_user_rows: 0,
                rows: rows.clone(),
                streaming: Some(stream_ix),
                status: TurnStatus::Running,
                ..ChatHistory::default()
            },
            cx,
        );
    });
    let cold_us = cold_start.elapsed().as_micros();

    let mut sync_samples = Vec::with_capacity(200);
    let mut read_samples = Vec::with_capacity(200);
    for tick in 0..200_usize {
        if let Some(ChatLine::Assistant { text, .. }) = rows.get_mut(stream_ix)
        {
            use std::fmt::Write;
            let _ = write!(text, " delta_{tick} **bold** `val={tick}`");
        }
        let history = ChatHistory {
            pending_user_rows: 0,
            rows: rows.clone(),
            streaming: Some(stream_ix),
            status: TurnStatus::Running,
            ..ChatHistory::default()
        };
        let t0 = std::time::Instant::now();
        feed.update(cx, |feed, cx| {
            feed.sync_history(Some("bench".into()), history, cx);
        });
        sync_samples.push(t0.elapsed().as_micros());

        let t1 = std::time::Instant::now();
        feed.read_with(cx, |feed, _| {
            let latest = feed.latest_deliverable_items().map_or(0, |v| v.len());
            let all = feed.all_deliverable_items().map_or(0, |v| v.len());
            let failed = feed.failed_verifications().len();
            std::hint::black_box((latest, all, failed));
        });
        read_samples.push(t1.elapsed().as_micros());
    }
    let (s_avg, s_p50, s_p95, s_max) = summarize_us(&mut sync_samples);
    let (r_avg, r_p50, r_p95, r_max) = summarize_us(&mut read_samples);
    eprintln!(
        "A2_BENCH sync_history: rows={} cold_us={cold_us} iters=200 avg_us={s_avg} p50_us={s_p50} p95_us={s_p95} max_us={s_max}",
        rows.len()
    );
    eprintln!(
        "A2_BENCH cached_deliverables_read: iters=200 avg_us={r_avg} p50_us={r_p50} p95_us={r_p95} max_us={r_max}"
    );
}

#[gpui::test]
fn diagnostics_renders_llm_telemetry_detail_and_provider_reported_context(
    cx: &mut gpui::TestAppContext,
) {
    use crate::ports::{
        ContextAccuracy, DiagnosticsSubView, InvocationKind, InvocationSpan,
        InvocationStatus, InvocationTelemetry,
    };

    let root = crate::test_support::temp_test_path("v2-telemetry-diag");
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");
    std::fs::write(
        sessions_dir.join("history.json"),
        serde_json::json!({
            "version": 1,
            "active": "router-telemetry-diag",
            "sessions": [
                {
                    "id": "router-telemetry-diag",
                    "title": "Telemetry Diag Session",
                    "titled": true,
                    "role": "router",
                    "updated_at": 1_765_000_000_600_u64,
                    "status": { "kind": "idle" },
                    "origin": { "kind": "home" },
                    "messages": [],
                    "telemetry": [
                        {
                            "kind": "llm_call",
                            "status": "ok",
                            "turn_index": 0,
                            "model_id": "deepseek-v4",
                            "input_tokens": 64000,
                            "output_tokens": 450,
                            "cache_read_tokens": 48000,
                            "cache_write_tokens": 1000
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");

    let (panel, root, cx) = build_harness_at_root(cx, root, true);
    let sid = panel.update(cx, |panel, cx| {
        let init_deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(20);
        while panel.agent.is_initializing() {
            assert!(
                std::time::Instant::now() < init_deadline,
                "panel agent initialization did not finish within 20s"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let sid = "router-telemetry-diag".to_owned();
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.refresh_board_snapshot(cx);
        panel
            .drawer
            .update(cx, |drawer, _| drawer.drawer_open = true);
        panel.handle_inspect(
            crate::ports::InspectRequest::Diagnostics {
                session_id: Some(sid.clone()),
                sub_view: DiagnosticsSubView::Calls,
                filter: None,
                focus: None,
            },
            cx,
        );
        cx.notify();
        sid
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);

    // After initial sync settles `diagnostics_sync_stamp` and drains
    // `AgentUpdate::Sessions`, seed a rich Ok LlmCall span with telemetry and
    // expand it to verify the calm borderless telemetry detail block renders
    // cleanly; provider-reported context flows directly from `AgentHandle`.
    panel.update(cx, |panel, cx| {
        panel.refresh_active_context_reports();
        panel.diagnostics_cache.cached_diagnostics = Some((
            sid.clone(),
            std::sync::Arc::new(vec![InvocationSpan {
                span_id: "t1-llm-1".to_owned(),
                parent_span_id: None,
                turn_index: 0,
                turn_title: "analyze revenue".to_owned(),
                agent_id: sid.clone(),
                kind: InvocationKind::LlmCall,
                name: "deepseek-v4".to_owned(),
                status: InvocationStatus::Ok,
                summary:
                    "64.0K in (48.0K cached) / 450 out | TTFT 120ms | stop"
                        .to_owned(),
                input_payload: None,
                output_payload: None,
                error_message: None,
                tool_call_id: None,
                report_id: None,
                telemetry: Some(InvocationTelemetry {
                    started_at_ms: Some(1_764_840_000_000),
                    duration_ms: Some(850),
                    ttft_ms: Some(120),
                    model_id: Some("deepseek-v4".to_owned()),
                    provider: Some("flowy".to_owned()),
                    request_id: Some("chatcmpl-123".to_owned()),
                    http_status: Some(200),
                    error_code: None,
                    stop_reason: Some("stop".to_owned()),
                    input_tokens: Some(64_000),
                    output_tokens: Some(450),
                    cache_read_tokens: Some(48_000),
                    cache_write_tokens: Some(1_000),
                }),
            }]),
        ));
        panel.drawer.update(cx, |drawer, cx| {
            drawer.toggle_diagnostics_span("t1-llm-1".to_owned(), cx);
        });
        cx.notify();
    });
    draw_settled(cx);

    // Expanding an Ok LlmCall span mounts the calm borderless telemetry block.
    assert!(
        cx.debug_bounds("drawer-diag-tel-box-t1-llm-1").is_some(),
        "Ok LlmCall span with telemetry must expand and mount telemetry detail block"
    );

    // Context Explorer switches cleanly to ProviderReported + cache hit banner.
    panel.update(cx, |panel, cx| {
        let clip_summary = panel
            .drawer
            .read(cx)
            .active_context_clipboard_summary(&sid)
            .expect("context summary");
        assert!(
            clip_summary.contains("64.0K")
                && !clip_summary.contains("~64.0K")
                && clip_summary.contains("measured"),
            "ProviderReported summary must drop `~` and say measured: {clip_summary}"
        );
        let rep = panel
            .diagnostics_cache
            .cached_active_context_reports
            .as_ref()
            .and_then(|(_, list)| list.first())
            .expect("cached report");
        assert_eq!(rep.accuracy, ContextAccuracy::ProviderReported);
        assert_eq!(rep.cache_read_tokens, Some(48_000));
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_diagnostics_sub_view(DiagnosticsSubView::Context, cx);
        });
    });
    draw_settled(cx);
    assert!(
        cx.debug_bounds("drawer-diag-ctx-body").is_some(),
        "Context pane mounted"
    );
    assert!(
        cx.debug_bounds("drawer-diag-ctx-cache-hit").is_some(),
        "Cache-hit hint must render when ProviderReported cache_read_tokens > 0"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

// --- PR-C: Layered Office Quick Preview Unit & GPUI Tests ---

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, body) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(body);
        let len = u32::try_from(body.len()).expect("entry len fits u32");
        let name_len =
            u16::try_from(name_bytes.len()).expect("name len fits u16");
        let local_offset = u32::try_from(out.len()).expect("offset fits u32");

        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(body);

        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = u32::try_from(out.len()).expect("cd offset fits u32");
    let cd_size = u32::try_from(central.len()).expect("cd size fits u32");
    let count = u16::try_from(entries.len()).expect("entry count fits u16");
    out.extend_from_slice(&central);

    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

fn sample_docx_bytes() -> Vec<u8> {
    build_stored_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        ),
        (
            "word/document.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Project Summary</w:t></w:r></w:p>
    <w:p><w:r><w:t>All milestones completed on schedule.</w:t></w:r></w:p>
  </w:body>
</w:document>"#,
        ),
    ])
}

fn sample_multi_sheet_xlsx_bytes() -> Vec<u8> {
    build_stored_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Q1 Metrics" sheetId="1" r:id="rId1"/>
    <sheet name="Team Roster" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Region</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Sales</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>North</t></is></c>
      <c r="B2"><v>880</v></c>
    </row>
  </sheetData>
</worksheet>"#,
        ),
        (
            "xl/worksheets/sheet2.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Lead</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Role</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>Lin</t></is></c>
      <c r="B2" t="inlineStr"><is><t>Design</t></is></c>
    </row>
  </sheetData>
</worksheet>"#,
        ),
    ])
}

fn sample_pptx_bytes() -> Vec<u8> {
    build_stored_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
  <Override PartName="/ppt/slides/slide2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/presentation.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId1"/>
    <p:sldId id="257" r:id="rId2"/>
  </p:sldIdLst>
</p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Launch Roadmap</a:t></a:r></a:p></p:txBody>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="3" name="Body 1"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Beta ships in May.</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:sld>"#,
        ),
        (
            "ppt/slides/slide2.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Body 2"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Customer rollout checklist.</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:sld>"#,
        ),
    ])
}

fn try_create_symlink(
    original: &std::path::Path,
    link: &std::path::Path,
) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(original, link).expect("symlink");
        true
    }
    #[cfg(windows)]
    {
        match std::os::windows::fs::symlink_file(original, link) {
            Ok(()) => true,
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(1314) =>
            {
                false
            }
            Err(error) => panic!("failed to create test symlink: {error}"),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (original, link);
        false
    }
}

#[test]
fn office_loader_parses_docx_xlsx_pptx_and_handles_corrupt_and_symlink_safely()
{
    let dir = crate::test_support::temp_test_dir("drawer-office-loader-suite");

    let docx = dir.join("summary.docx");
    std::fs::write(&docx, sample_docx_bytes()).expect("write docx");
    let (body, fp) = crate::drawer::load_file_preview_with_fingerprint(
        docx.to_str().expect("utf8 path"),
    );
    assert!(fp.is_some());
    match body {
        PreviewBody::OfficeDocument {
            markdown,
            truncated,
            bytes,
        } => {
            assert!(!truncated);
            assert!(bytes > 0);
            assert!(markdown.contains("Project Summary"), "{markdown}");
            assert!(
                markdown.contains("All milestones completed on schedule."),
                "{markdown}"
            );
        }
        other => panic!("expected OfficeDocument, got {other:?}"),
    }

    let xlsx = dir.join("metrics.xlsx");
    std::fs::write(&xlsx, sample_multi_sheet_xlsx_bytes()).expect("write xlsx");
    let (body, fp) = crate::drawer::load_file_preview_with_fingerprint(
        xlsx.to_str().expect("utf8 path"),
    );
    assert!(fp.is_some());
    match body {
        PreviewBody::Workbook {
            sheets,
            truncated_sheets,
            bytes,
        } => {
            assert!(!truncated_sheets);
            assert!(bytes > 0);
            assert_eq!(sheets.len(), 2);
            assert_eq!(sheets[0].name, "Q1 Metrics");
            assert_eq!(sheets[0].headers, vec!["Region", "Sales"]);
            assert_eq!(sheets[0].rows, vec![vec!["North", "880"]]);
            assert_eq!(sheets[1].name, "Team Roster");
            assert_eq!(sheets[1].headers, vec!["Lead", "Role"]);
            assert_eq!(sheets[1].rows, vec![vec!["Lin", "Design"]]);
        }
        other => panic!("expected Workbook, got {other:?}"),
    }

    let pptx = dir.join("roadmap.pptx");
    std::fs::write(&pptx, sample_pptx_bytes()).expect("write pptx");
    let (body, fp) = crate::drawer::load_file_preview_with_fingerprint(
        pptx.to_str().expect("utf8 path"),
    );
    assert!(fp.is_some());
    match body {
        PreviewBody::PresentationOutline {
            slide_count,
            outline_markdown,
            truncated,
            bytes,
        } => {
            assert_eq!(slide_count, 2);
            assert!(!truncated);
            assert!(bytes > 0);
            assert!(
                outline_markdown.contains("## 1. Launch Roadmap"),
                "{outline_markdown}"
            );
            assert!(
                outline_markdown.contains("Beta ships in May."),
                "{outline_markdown}"
            );
            assert!(outline_markdown.contains("## 2\n"), "{outline_markdown}");
            assert!(
                !outline_markdown.contains("Slide 2"),
                "untitled slide must stay locale-neutral: {outline_markdown}"
            );
        }
        other => panic!("expected PresentationOutline, got {other:?}"),
    }

    // Corrupt .docx fails closed with localized notice (never panics).
    let bad_docx = dir.join("corrupt.docx");
    std::fs::write(&bad_docx, b"not a valid ooxml zip")
        .expect("write bad docx");
    let (body, fp) = crate::drawer::load_file_preview_with_fingerprint(
        bad_docx.to_str().expect("utf8 path"),
    );
    assert!(fp.is_some());
    assert!(matches!(
        body,
        PreviewBody::Notice("drawer.preview_office_invalid")
    ));

    // Corrupt .pptx gracefully falls back to DocumentCard so fullscreen/external open stay usable.
    let bad_pptx = dir.join("exotic.pptx");
    std::fs::write(&bad_pptx, b"corrupt pptx payload").expect("write bad pptx");
    let (body, fp) = crate::drawer::load_file_preview_with_fingerprint(
        bad_pptx.to_str().expect("utf8 path"),
    );
    assert!(fp.is_some());
    assert!(matches!(
        body,
        PreviewBody::DocumentCard {
            kind: PaginatedDocumentKind::Pptx,
            ..
        }
    ));

    // Symlink to a valid .docx is rejected fail-closed before reading bytes.
    let link = dir.join("linked.docx");
    if try_create_symlink(&docx, &link) {
        let (body, fp) = crate::drawer::load_file_preview_with_fingerprint(
            link.to_str().expect("utf8 path"),
        );
        assert!(fp.is_none());
        assert!(matches!(body, PreviewBody::Notice("chat.preview_missing")));
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn drawer_office_preview_renders_docx_switches_xlsx_sheets_and_launches_pptx_fullscreen(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "office-drawer-preview", true);
    let work_dir = root.join("office-fixtures");
    std::fs::create_dir_all(&work_dir).expect("fixture dir");
    let docx_path = work_dir.join("brief.docx");
    let xlsx_path = work_dir.join("budget.xlsx");
    let pptx_path = work_dir.join("deck.pptx");
    std::fs::write(&docx_path, sample_docx_bytes()).expect("write docx");
    std::fs::write(&xlsx_path, sample_multi_sheet_xlsx_bytes())
        .expect("write xlsx");
    std::fs::write(&pptx_path, sample_pptx_bytes()).expect("write pptx");

    let fullscreen_events: std::rc::Rc<std::cell::RefCell<Vec<String>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let events_sink = fullscreen_events.clone();
    let sub = cx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event, _| {
            if let crate::panel::StudioEvent::PreviewLocalFile(req) = event {
                events_sink.borrow_mut().push(req.path.clone());
            }
        })
    });

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel
            .drawer
            .update(cx, |drawer, _| drawer.drawer_open = true);
        panel.set_preview_file(
            Some(docx_path.to_string_lossy().into_owned()),
            cx,
        );
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
    draw_settled(cx);

    // 1. DOCX renders with honest quick-preview hint and supports Source mode.
    panel.read_with(cx, |panel, cx| {
        assert!(matches!(
            panel.drawer.read(cx).preview_state.body(),
            Some(PreviewBody::OfficeDocument { .. })
        ));
    });
    assert!(
        cx.debug_bounds("drawer-office-docx-body").is_some(),
        "DOCX preview body must mount"
    );
    assert!(
        cx.debug_bounds("drawer-office-quick-hint").is_some(),
        "DOCX honest quick-preview hint must mount"
    );
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer
                .set_preview_state_mode(crate::drawer::PreviewMode::Source, cx);
        });
    });
    draw_settled(cx);
    assert!(
        cx.debug_bounds("drawer-source-scroll").is_some(),
        "DOCX Source mode must mount source viewer"
    );

    // 2. Multi-sheet XLSX renders sheet 1, then clicking sheet tab 2 switches `active_sheet`
    //    and renders sheet 2 cells + updates copyable TSV to sheet 2.
    panel.update(cx, |panel, cx| {
        panel.set_preview_file(
            Some(xlsx_path.to_string_lossy().into_owned()),
            cx,
        );
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert_eq!(drawer.preview_state.active_sheet, 0);
        assert!(matches!(
            drawer.preview_state.body(),
            Some(PreviewBody::Workbook { sheets, .. }) if sheets.len() == 2
        ));
    });
    assert!(
        cx.debug_bounds("drawer-office-xlsx-body").is_some(),
        "XLSX workbook body must mount"
    );
    assert!(
        cx.debug_bounds("drawer-xlsx-active-sheet-0").is_some(),
        "Sheet 1 must render initially"
    );
    let sheet_tab_2 = cx
        .debug_bounds("drawer-xlsx-sheet-1")
        .expect("Sheet 2 tab button must mount for multi-sheet workbook");
    cx.simulate_click(sheet_tab_2.center(), gpui::Modifiers::none());
    draw_settled(cx);

    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert_eq!(
            drawer.preview_state.active_sheet, 1,
            "Clicking sheet tab 2 must switch active_sheet to 1"
        );
        let body = drawer.preview_state.body().expect("Workbook body loaded");
        assert_eq!(
            crate::drawer::file_preview::copyable_text(
                body,
                crate::drawer::PreviewMode::Rendered,
                drawer.preview_state.active_sheet,
            ),
            Some("Lead\tRole\nLin\tDesign")
        );
        assert_eq!(
            crate::drawer::file_preview::copyable_text(
                body,
                crate::drawer::PreviewMode::Source,
                drawer.preview_state.active_sheet,
            ),
            Some("Lead\tRole\nLin\tDesign")
        );
    });
    assert!(
        cx.debug_bounds("drawer-xlsx-active-sheet-1").is_some(),
        "Sheet 2 table container must render after clicking sheet tab 2"
    );
    assert!(
        cx.debug_bounds("preview-table").is_some(),
        "Native grid table preview must render for active sheet 2"
    );
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer
                .set_preview_state_mode(crate::drawer::PreviewMode::Source, cx);
        });
    });
    draw_settled(cx);
    assert!(
        cx.debug_bounds("drawer-source-scroll").is_some(),
        "XLSX Source TSV mode must mount source viewer for active sheet 2"
    );

    // 2b. Refreshing an `.xlsx` with fewer sheets clamps `active_sheet` safely to 0.
    let single_sheet_xlsx = build_stored_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Only Sheet" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Status</t></is></c></row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>Done</t></is></c></row>
  </sheetData>
</worksheet>"#,
        ),
    ]);
    std::fs::write(&xlsx_path, single_sheet_xlsx)
        .expect("overwrite 1-sheet xlsx");
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_preview_state_mode(
                crate::drawer::PreviewMode::Rendered,
                cx,
            );
        });
        panel.sync_drawer_files(cx);
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert_eq!(
            drawer.preview_state.active_sheet, 0,
            "Refreshing to a 1-sheet workbook must clamp active_sheet back to 0"
        );
        let body = drawer.preview_state.body().expect("Reloaded Workbook body");
        assert_eq!(
            crate::drawer::file_preview::copyable_text(
                body,
                crate::drawer::PreviewMode::Rendered,
                0,
            ),
            Some("Status\nDone")
        );
    });
    assert!(
        cx.debug_bounds("drawer-xlsx-active-sheet-0").is_some(),
        "Clamped single sheet must render cleanly after refresh"
    );

    // 2c. Empty worksheet renders calm localized empty state and hides empty copy.
    let empty_sheet_xlsx = build_stored_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Blank" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#,
        ),
    ]);
    let empty_xlsx_path = work_dir.join("blank.xlsx");
    std::fs::write(&empty_xlsx_path, empty_sheet_xlsx)
        .expect("write blank xlsx");
    panel.update(cx, |panel, cx| {
        panel.set_preview_file(
            Some(empty_xlsx_path.to_string_lossy().into_owned()),
            cx,
        );
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        let body = panel
            .drawer
            .read(cx)
            .preview_state
            .body()
            .expect("Blank workbook loaded");
        assert_eq!(
            crate::drawer::file_preview::copyable_text(
                body,
                crate::drawer::PreviewMode::Rendered,
                0,
            ),
            None,
            "Empty sheet must hide empty Copy action"
        );
    });
    assert!(
        cx.debug_bounds("drawer-office-empty").is_some(),
        "Empty worksheet must render quiet localized empty state instead of blank box"
    );

    // 3. PPTX resets `active_sheet`, renders outline + quick hint + fullscreen slide deck action.
    let pptx_str = pptx_path.to_string_lossy().into_owned();
    panel.update(cx, |panel, cx| {
        panel.set_preview_file(Some(pptx_str.clone()), cx);
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert_eq!(
            drawer.preview_state.active_sheet, 0,
            "Opening a new file must reset active_sheet to 0"
        );
        assert!(matches!(
            drawer.preview_state.body(),
            Some(PreviewBody::PresentationOutline { slide_count: 2, .. })
        ));
    });
    assert!(
        cx.debug_bounds("drawer-office-pptx-body").is_some(),
        "PPTX outline body must mount"
    );
    let fullscreen_btn = cx
        .debug_bounds("drawer-pptx-fullscreen")
        .expect("PPTX fullscreen visual slide deck button must mount");
    cx.simulate_click(fullscreen_btn.center(), gpui::Modifiers::none());
    draw_settled(cx);
    assert_eq!(
        fullscreen_events.borrow().as_slice(),
        &[pptx_str],
        "Clicking PPTX fullscreen action must emit StudioEvent::PreviewLocalFile"
    );

    drop(sub);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn refresh_active_context_reports_succeeds_even_with_empty_board_snapshot(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "empty-board-ctx", true);
    let sid = panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        // Simulate Chat context refresh before any global Board snapshot ran.
        panel.board_snapshot = crate::ports::WorkBoardSnapshot::default();
        panel.diagnostics_cache.cached_active_context_reports = None;
        panel.refresh_active_context_reports();
        sid
    });
    panel.read_with(cx, |panel, _| {
        assert!(
            panel.board_snapshot.sessions.is_empty(),
            "single-session context refresh must not depend on populating global board_snapshot"
        );
        let report = panel
            .active_router_context_report(Some(&sid))
            .expect("router context report computed directly for active session");
        assert!(report.is_router);
        assert!(report.used_tokens > 0);
        assert!(report.context_window_tokens > 0);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn refresh_active_context_reports_ignores_stale_board_snapshot(
    cx: &mut gpui::TestAppContext,
) {
    use flowy_agent::ReportedContextUsage;

    let root = crate::test_support::temp_test_path("stale-board-ctx");
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");
    std::fs::write(
        sessions_dir.join("history.json"),
        serde_json::json!({
            "version": 1,
            "active": "router-stale",
            "sessions": [
                {
                    "id": "router-stale",
                    "title": "Fresh Telemetry Session",
                    "titled": true,
                    "role": "router",
                    "updated_at": 1_765_000_000_500_u64,
                    "status": { "kind": "idle" },
                    "origin": { "kind": "home" },
                    "messages": [],
                    "telemetry": [
                        {
                            "kind": "llm_call",
                            "status": "ok",
                            "turn_index": 0,
                            "model_id": "deepseek-v4",
                            "input_tokens": 42000,
                            "output_tokens": 300,
                            "cache_read_tokens": 12000
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = flowy_ui::UiContext::new(
            flowy_ui::ThemeOptions::default(),
            false,
            cx,
        );
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(vcx, |panel, cx| {
        let init_deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(20);
        while panel.agent.is_initializing() {
            assert!(
                std::time::Instant::now() < init_deadline,
                "panel agent initialization did not finish within 20s"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("router-stale", cx);
        panel.surface = StudioSurface::Chat;
        panel.refresh_board_snapshot(cx);
        // Mutate cached board_snapshot to stale usage for the same root_sid.
        let group = panel
            .board_snapshot
            .sessions
            .iter_mut()
            .find(|g| g.session_id == "router-stale")
            .expect("session present in board_snapshot");
        group.router_context_stats.latest_reported_context =
            Some(ReportedContextUsage {
                total_input_tokens: 1_234,
                output_tokens: 10,
                cache_read_tokens: None,
                cache_write_tokens: None,
            });
        panel.diagnostics_cache.cached_active_context_reports = None;
        panel.refresh_active_context_reports();
    });
    panel.read_with(vcx, |panel, _| {
        let report = panel
            .active_router_context_report(Some("router-stale"))
            .expect("fresh router context report computed");
        assert_eq!(
            report.used_tokens, 42_000,
            "refresh_active_context_reports must compute fresh single-session context instead of returning stale board_snapshot (1_234)"
        );
        assert_eq!(report.cache_read_tokens, Some(12_000));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_image_preview_enforces_bounded_exif_decode_drops_gpu_textures_and_syncs_code_exts(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) = build_harness(cx, "drawer-image-unify", true);

    // 1. Valid 4x2 PNG loads to upright RenderImage; closing/replacing queues GPU drop and drains on render.
    let valid_png = root.join("photo.png");
    let mut png_bytes = Vec::new();
    image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .expect("encode png");
    std::fs::write(&valid_png, &png_bytes).expect("write valid png");

    let valid_path = valid_png.to_string_lossy().into_owned();
    let loaded = load_file_preview(&valid_path);
    assert!(
        matches!(loaded, PreviewBody::Image { dims: (4, 2), .. }),
        "valid PNG must decode into bounded RenderImage with exact dims; got {loaded:?}"
    );
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, _| {
            drawer.preview_state.set_body(Some(loaded));
            assert_eq!(drawer.preview_state.pending_image_drop_count(), 0);
            drawer.preview_state.clear();
            assert_eq!(
                drawer.preview_state.pending_image_drop_count(),
                1,
                "clearing PreviewBody::Image must queue evicted RenderImage for GPU release"
            );
        });
    });
    draw_settled(cx);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .preview_state
                .pending_image_drop_count(),
            0,
            "StudioPanel::render must drain pending GPU RenderImage drops"
        );
    });

    // 2. Spoofed `.png` with garbage text fails closed cleanly.
    let spoofed = root.join("spoofed.png");
    std::fs::write(&spoofed, b"definitely not png bytes")
        .expect("write spoofed png");
    assert!(matches!(
        load_file_preview(&spoofed.to_string_lossy()),
        PreviewBody::Notice("library.error.render")
    ));

    // 3. Decompression-bomb PNG header (50_000 x 50_000) fails closed as too large.
    let bomb_png = root.join("bomb.png");
    let mut ihdr = Vec::with_capacity(17);
    ihdr.extend_from_slice(b"IHDR");
    ihdr.extend_from_slice(&50_000_u32.to_be_bytes());
    ihdr.extend_from_slice(&50_000_u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in &ihdr {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    let mut bomb_bytes = vec![137, 80, 78, 71, 13, 10, 26, 10];
    bomb_bytes.extend_from_slice(&13_u32.to_be_bytes());
    bomb_bytes.extend_from_slice(&ihdr);
    bomb_bytes.extend_from_slice(&(!crc).to_be_bytes());
    std::fs::write(&bomb_png, &bomb_bytes).expect("write bomb png");
    assert!(matches!(
        load_file_preview(&bomb_png.to_string_lossy()),
        PreviewBody::Notice("chat.preview_too_large")
    ));

    // 4. `.env` / `.ini` load as Code in Drawer AND are fullscreen-eligible in Lightbox.
    let env_file = root.join("config.env");
    std::fs::write(&env_file, "KEY=VALUE\n").expect("write env");
    let env_path = env_file.to_string_lossy().into_owned();
    assert!(crate::drawer::file_preview::extension_supports_fullscreen(
        &env_path
    ));
    assert!(matches!(
        load_file_preview(&env_path),
        PreviewBody::Code { ref language, .. } if language == "env"
    ));

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_image_preview_preserves_aspect_height_and_drains_when_studio_unmounted(
    cx: &mut gpui::TestAppContext,
) {
    struct UnmountedAwareHost {
        mount_studio: bool,
        panel: gpui::Entity<StudioPanel>,
    }

    impl gpui::Render for UnmountedAwareHost {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<'_, Self>,
        ) -> impl gpui::IntoElement {
            self.panel.update(cx, |panel, cx| {
                panel.drain_evicted_images(window, cx);
            });
            gpui::div()
                .size_full()
                .flex()
                .flex_row()
                .when(self.mount_studio, |row| row.child(self.panel.clone()))
        }
    }

    let root = scratch("drawer-img-layout", "root");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create root");

    let write_png = |name: &str, w: u32, h: u32| -> String {
        let path = root.join(name);
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba([40, 120, 200, 255]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");
        std::fs::write(&path, &bytes).expect("write png");
        path.to_string_lossy().into_owned()
    };

    let landscape = write_png("landscape.png", 1280, 720);
    let portrait = write_png("portrait.png", 600, 1200);
    let tiny = write_png("tiny.png", 40, 24);

    let store_root = root.clone();
    let (host, cx) = cx.add_window_view(move |window, cx| {
        let ui = flowy_ui::UiContext::new(
            flowy_ui::ThemeOptions::default(),
            false,
            cx,
        );
        let panel = cx.new(|cx| {
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
                ui,
                window,
                cx,
            )
        });
        UnmountedAwareHost {
            mount_studio: true,
            panel,
        }
    });
    let panel = host.read_with(cx, |h, _| h.panel.clone());
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.drawer.update(cx, |drawer, _| {
            drawer.drawer_width = 360.0;
            drawer.drawer_open = true;
        });
        panel.set_preview_file(Some(landscape.clone()), cx);
    });
    draw_settled(cx);

    let landscape_h = f32::from(
        cx.debug_bounds("drawer-image-preview")
            .expect("landscape drawer-image-preview must mount")
            .size
            .height,
    );
    assert!(
        (165.0..=215.0).contains(&landscape_h),
        "1280x720 landscape preview in 360px drawer must scale proportionally (~189px), not letterbox to 420px; got {landscape_h}"
    );

    panel.update(cx, |panel, cx| {
        panel.set_preview_file(Some(portrait.clone()), cx);
    });
    draw_settled(cx);

    let portrait_h = f32::from(
        cx.debug_bounds("drawer-image-preview")
            .expect("portrait drawer-image-preview must mount")
            .size
            .height,
    );
    assert!(
        (415.0..=426.0).contains(&portrait_h),
        "600x1200 portrait preview must cap cleanly near 420px; got {portrait_h}"
    );

    panel.update(cx, |panel, cx| {
        panel.set_preview_file(Some(tiny.clone()), cx);
    });
    draw_settled(cx);

    let tiny_h = f32::from(
        cx.debug_bounds("drawer-image-preview")
            .expect("tiny drawer-image-preview must mount")
            .size
            .height,
    );
    assert!(
        (22.0..=30.0).contains(&tiny_h),
        "40x24 tiny image must stay at native 1:1 height (~26px with border) without upscaling; got {tiny_h}"
    );

    // Simulate sign-out / section switch: clear drawer image AND unmount StudioPanel before next frame.
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, _| {
            drawer.preview_state.clear();
            assert_eq!(
                drawer.preview_state.pending_image_drop_count(),
                1,
                "clearing active image preview must queue GPU texture drop"
            );
        });
    });
    host.update(cx, |host, cx| {
        host.mount_studio = false;
        cx.notify();
    });
    draw_settled(cx);

    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .preview_state
                .pending_image_drop_count(),
            0,
            "host shell root frame must drain pending GPU textures even when StudioPanel is unmounted"
        );
    });

    drop(host);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_deliverable_badge_clears_green_pass_after_undo_stale_or_deleted(
    cx: &mut gpui::TestAppContext,
) {
    use flowy_studio_ports::{
        UndoTargetSummary, VerifyCheckState, VerifyCheckSummary,
        VerifyReportFreshness, VerifySummaryProjection,
    };

    let (panel, root, cx) = build_harness(cx, "drawer-post-undo-badge", true);
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let deck = ws.join("demo_pitch.pptx");
    std::fs::write(&deck, b"PK\x03\x04deck-bytes").unwrap();
    let deck_str = deck.to_string_lossy().into_owned();

    let sid = panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("session");
        panel.open_session(&sid, cx);
        panel.surface = StudioSurface::Chat;
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid.clone()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        ChatLine::User {
                            text: "Create pitch deck".into(),
                            message_id: None,
                            submission: None,
                        },
                        ChatLine::FileChanges {
                            files: vec![FileEntry {
                                path: deck_str.clone(),
                                change: FileChangeKind::Add,
                                added: 1,
                                removed: 0,
                                binary: true,
                            }],
                        },
                        ChatLine::Verification {
                            report_id: "vr-demo-1".into(),
                            artifact_path: deck_str.clone(),
                            artifact_hash: "abcdef12".into(),
                            ok: true,
                            issues: Vec::new(),
                            semantic_hint: None,
                            override_used: false,
                            provenance_warnings: Vec::new(),
                            source_session_id: None,
                        },
                    ],
                    streaming: None,
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            feed.set_verify_summary(
                Some(VerifySummaryProjection {
                    run_id: "vr-demo-1".into(),
                    task_id: "task-demo-1".into(),
                    artifact_name: "demo_pitch.pptx".into(),
                    artifact_path: deck_str.clone(),
                    artifact_sha256_short: "abcdef12".into(),
                    freshness: VerifyReportFreshness::Fresh,
                    stale_reason: None,
                    checks: vec![VerifyCheckSummary {
                        check_name: "ooxml_zip".into(),
                        phase: "L1".into(),
                        state: VerifyCheckState::Passed,
                        code: None,
                        detail: None,
                    }],
                    undo_targets: vec![UndoTargetSummary::new(
                        "task-demo-1",
                        &deck_str,
                        0,
                    )],
                }),
                cx,
            );
        });
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_session_undo_targets(
                Some(sid.clone()),
                vec![UndoTargetSummary::new("task-demo-1", &deck_str, 0)],
                cx,
            );
        });
        panel.toggle_deliverables(cx);
        sid
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Before undo: green verified badge is displayed.
    assert!(
        cx.debug_bounds("deliverable-badge-verified-0").is_some(),
        "fresh verified deliverable must show green verified badge before undo"
    );
    assert!(cx.debug_bounds("deliverable-badge-stale-0").is_none());

    // Case 1: Undo restores an older on-disk file so file still exists, while
    // live host verification marks the artifact Stale -> green badge must turn Stale!
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.stale_verify_artifact_path =
                Some(crate::ports::display_path_str(&deck_str));
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        cx.debug_bounds("deliverable-badge-verified-0").is_none(),
        "stale post-undo deliverable must NOT display green verified badge"
    );
    assert!(
        cx.debug_bounds("deliverable-badge-stale-0").is_some(),
        "stale post-undo deliverable still on disk must display stale badge"
    );

    // Case 2: Newly created file deleted by undo -> `set_session_undo_targets`
    // re-probes metadata automatically and reflects MissingOrMoved honestly!
    std::fs::remove_file(&deck).unwrap();
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.set_session_undo_targets(Some(sid.clone()), Vec::new(), cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let key = crate::ports::canonical_path_key(&deck_str);
    panel.read_with(cx, |panel, cx| {
        assert_eq!(
            panel
                .drawer
                .read(cx)
                .deliverable_statuses
                .get(&key)
                .copied(),
            Some(FileIndexStatus::MissingOrMoved),
            "post-undo metadata re-probe must detect removed deliverable"
        );
    });
    assert!(
        cx.debug_bounds("deliverable-badge-verified-0").is_none(),
        "deleted post-undo deliverable must NOT display green verified badge"
    );
    assert!(
        cx.debug_bounds("deliverable-badge-missing-0").is_some(),
        "deleted post-undo deliverable must display file_missing_badge"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn refresh_drawer_metadata_fences_stale_async_results_across_session_switch(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, cx) =
        build_harness(cx, "drawer-meta-session-fence", true);
    let work_dir = root.join("files");
    std::fs::create_dir_all(&work_dir).unwrap();
    let file_a = work_dir.join("session_a_deck.pptx");
    std::fs::write(&file_a, b"PK\x03\x04deck-a").unwrap();
    let file_a_str = file_a.to_string_lossy().into_owned();
    let file_a_key = crate::ports::canonical_path_key(&file_a_str);

    let (sid_a, sid_b) = panel.update(cx, |panel, cx| {
        let sid_a = panel.agent.create_router_session().expect("session A");
        let sid_b = panel.agent.create_router_session().expect("session B");
        panel.open_session(&sid_a, cx);
        panel.surface = StudioSurface::Chat;
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid_a.clone()),
                flowy_agent::ChatHistory {
                    rows: vec![ChatLine::FileChanges {
                        files: vec![FileEntry {
                            path: file_a_str.clone(),
                            change: FileChangeKind::Add,
                            added: 1,
                            removed: 0,
                            binary: true,
                        }],
                    }],
                    status: TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            drawer.stale_verify_artifact_path = Some(file_a_str.clone());
            drawer.set_session_undo_targets(
                Some(sid_a.clone()),
                vec![flowy_studio_ports::UndoTargetSummary::new(
                    "task-a",
                    &file_a_str,
                    0,
                )],
                cx,
            );
            // Spawn in-flight metadata refresh on session A, then immediately
            // switch session to B before the background probe applies!
            drawer.refresh_drawer_metadata(cx);
            let (gen_before_switch, has_task_before) =
                drawer.drawer_meta_fence_for_test();
            assert!(has_task_before);

            panel.agent.select_session(&sid_b).expect("switch to B");
            drawer.clear_undo_targets_if_session_changed(Some(&sid_b), cx);
            let (gen_after_switch, has_task_after) =
                drawer.drawer_meta_fence_for_test();
            assert_ne!(
                gen_after_switch, gen_before_switch,
                "session switch must bump drawer_meta_generation"
            );
            assert!(
                !has_task_after,
                "session switch must cancel in-flight drawer_meta_task"
            );
            assert!(
                drawer.stale_verify_artifact_path.is_none(),
                "session switch must clear stale_verify_artifact_path"
            );
        });
        (sid_a, sid_b)
    });

    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            drawer.stale_verify_artifact_path.is_none(),
            "stale session A metadata must not leak into session B"
        );
        assert!(
            !drawer.deliverable_statuses.contains_key(&file_a_key),
            "in-flight session A file probe must be fenced after session switch"
        );
    });

    // Also verify `set_session_undo_targets(None, ...)` fences in-flight tasks & clears stale path,
    // AND direct `agent.select_session` mismatch aborts in-flight apply even without clear_undo_targets!
    panel.update(cx, |panel, cx| {
        panel.agent.select_session(&sid_a).expect("select A");
        panel.drawer.update(cx, |drawer, cx| {
            drawer.stale_verify_artifact_path = Some(file_a_str.clone());
            drawer.refresh_drawer_metadata(cx);
            let (gen_before_none, _) = drawer.drawer_meta_fence_for_test();
            drawer.set_session_undo_targets(None, Vec::new(), cx);
            let (gen_after_none, has_task_after_none) =
                drawer.drawer_meta_fence_for_test();
            assert_ne!(gen_after_none, gen_before_none);
            assert!(!has_task_after_none);
            assert!(drawer.stale_verify_artifact_path.is_none());

            // Now start a refresh on A, switch active session directly on AgentHandle to B
            // (without bumping generation), and confirm active_session_id check fences apply!
            drawer.refresh_drawer_metadata(cx);
            panel.agent.select_session(&sid_b).expect("select B");
        });
    });

    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        assert!(
            !drawer.deliverable_statuses.contains_key(&file_a_key),
            "active_session_id check in refresh_drawer_metadata must abort cross-session apply"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
