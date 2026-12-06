use super::PreviewPanel;
use super::table::raster_bytes;
use crate::{ArtifactAvailability, Category, LibraryItem, preview};
use flowy_i18n::I18n;
use flowy_ui::{self as ui, UiContext};
use gpui::{Entity, TestAppContext, VisualTestContext, Window, prelude::*, px};

fn load_preview(cx: &mut VisualTestContext) -> Entity<PreviewPanel> {
    // Keep the test window empty so only explicit render requests drive the
    // scheduler. The existing three-page fixture exercises real rasters.
    let panel = cx.update(|_, cx| {
        let ui = UiContext::new(ui::ThemeOptions::default(), false, cx);
        cx.new(|cx| {
            PreviewPanel::new(
                LibraryItem {
                    id: "preview-test".into(),
                    title: "Preview test".into(),
                    original_name: "preview-test.pdf".into(),
                    description: String::new(),
                    category: Category::Document,
                    date: String::new(),
                    time: String::new(),
                    pending: false,
                    preview: None,
                    size_bytes: None,
                    extension: "pdf".into(),
                    media_type: None,
                    delivered_at_ms: 0,
                    delivered_date: String::new(),
                    delivered_time: String::new(),
                    source_session_id: "session".into(),
                    source_title: "Preview test".into(),
                    source_deleted: false,
                    source_unavailable: false,
                    favorite: false,
                    availability: ArtifactAvailability::Available,
                    override_used: false,
                },
                1,
                I18n::embedded("Flowy"),
                ui,
                cx,
            )
        })
    });
    panel.update(cx, |panel, cx| {
        panel.set_bytes(
            1,
            Ok(include_bytes!(
                "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
            )
            .to_vec()),
            cx,
        );
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| assert!(panel.document.is_some()));
    panel
}

fn request(
    cx: &mut VisualTestContext,
    panel: &Entity<PreviewPanel>,
    scale: f32,
    budget: usize,
) {
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.request_render(scale, budget, window, cx);
        });
    });
}

#[gpui::test]
fn unavailable_item_invalidates_preview_and_late_host_bytes(
    cx: &mut TestAppContext,
) {
    let cx = cx.add_empty_window();
    let panel = load_preview(cx);
    request(cx, &panel, 0.01, preview::CACHE_BYTES);
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(panel.document.is_some());
        let mut missing = panel.item.clone();
        missing.availability = ArtifactAvailability::Missing;
        panel.set_item(missing, cx);
        assert!(panel.document.is_none());
        assert!(panel.cache.is_empty());
        assert_eq!(panel.error, Some("library.availability.missing"));
        panel.set_bytes(
            1,
            Ok(include_bytes!(
                "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
            )
            .to_vec()),
            cx,
        );
        assert!(panel.load_task.is_none());
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| assert!(panel.document.is_none()));
}

#[gpui::test]
fn newer_host_read_ignores_previous_payload(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let panel = load_preview(cx);
    panel.update(cx, |panel, cx| {
        panel.request_bytes(2, cx);
        panel.set_bytes(
            1,
            Ok(include_bytes!(
                "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
            )
            .to_vec()),
            cx,
        );
        assert!(panel.load_task.is_none());
        panel.set_bytes(
            2,
            Ok(include_bytes!(
                "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
            )
            .to_vec()),
            cx,
        );
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.document.as_ref().unwrap().dims.len(), 3);
    });
}

#[gpui::test]
fn current_raster_has_priority_over_prefetch_and_zoom_fallback(
    cx: &mut TestAppContext,
) {
    let cx = cx.add_empty_window();
    let panel = load_preview(cx);
    let budget = 800;
    request(cx, &panel, 0.01, budget);
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.cache.keys().copied().collect::<Vec<_>>(), [(0, 1)]);
    });
    request(cx, &panel, 0.01, budget);
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.cache.contains_key(&(1, 1)));
    });

    panel.update(cx, |panel, cx| panel.set_zoom(Some(0.02), cx));
    request(cx, &panel, 0.02, budget);
    cx.read_entity(&panel, |panel, _| {
        // The old current-page fallback plus this output would exceed
        // the budget, so release the fallback before starting the job.
        assert!(panel.cache.is_empty());
        assert!(panel.render_task.is_some());
    });
    cx.run_until_parked();
    request(cx, &panel, 0.02, budget);
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.render_task.is_none());
        assert_eq!(panel.cache.keys().copied().collect::<Vec<_>>(), [(0, 2)]);
        assert!(raster_bytes(&panel.cache[&(0, 2)]) <= budget);
    });
}

#[gpui::test]
fn page_and_zoom_changes_discard_the_in_flight_raster(cx: &mut TestAppContext) {
    let cx = cx.add_empty_window();
    let panel = load_preview(cx);
    let budget = 800;
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.request_render(0.01, budget, window, cx);
            panel.go(2, cx);
            panel.set_zoom(Some(0.02), cx);
            panel.request_render(0.02, budget, window, cx);
            assert!(panel.render_task.is_some());
            assert_eq!(panel.requested, Some((2, 2)));
        });
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.render_task.is_none());
        assert!(panel.cache.is_empty());
        assert!(panel.error.is_none());
    });
    request(cx, &panel, 0.02, budget);
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.cache.keys().copied().collect::<Vec<_>>(), [(2, 2)]);
    });
}

fn open_panel_with_bytes<'a>(
    cx: &'a mut TestAppContext,
    extension: &str,
    bytes: Vec<u8>,
) -> (Entity<PreviewPanel>, &'a mut VisualTestContext) {
    let ext = extension.to_owned();
    let (panel, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(ui::ThemeOptions::default(), false, cx);
        PreviewPanel::new(
            LibraryItem {
                id: format!("preview-{ext}"),
                title: format!("sample.{ext}"),
                original_name: format!("sample.{ext}"),
                description: String::new(),
                category: Category::Document,
                date: String::new(),
                time: String::new(),
                pending: false,
                preview: None,
                size_bytes: None,
                extension: ext.clone(),
                media_type: None,
                delivered_at_ms: 0,
                delivered_date: String::new(),
                delivered_time: String::new(),
                source_session_id: "session".into(),
                source_title: "Preview test".into(),
                source_deleted: false,
                source_unavailable: false,
                favorite: false,
                availability: ArtifactAvailability::Available,
                override_used: false,
            },
            1,
            I18n::embedded("Flowy"),
            ui,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        panel.set_bytes(1, Ok(bytes), cx);
    });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    cx.run_until_parked();
    (panel, cx)
}

#[gpui::test]
fn markdown_preview_renders_without_pagination_footer(cx: &mut TestAppContext) {
    let (panel, cx) = open_panel_with_bytes(
        cx,
        "md",
        b"# Title\n\n- [x] Done\n\n~~old~~".to_vec(),
    );
    cx.read_entity(&panel, |panel, _| {
        let doc = panel.document.as_ref().unwrap();
        assert!(!doc.is_paginated());
        assert!(doc.markdown_source().is_some());
        assert!(panel.render_task.is_none());
        assert!(panel.cache.is_empty());
    });
    assert!(cx.debug_bounds("preview-markdown").is_some());
    assert!(cx.debug_bounds("preview-zoom-in").is_none());
}

#[gpui::test]
fn csv_and_tsv_preview_render_table_without_pagination_footer(
    cx: &mut TestAppContext,
) {
    {
        let (panel, cx) = open_panel_with_bytes(
            cx,
            "csv",
            "\u{feff}name,note\r\n\"Alice, B.\",\"line1\n\"\"ok\"\"\"\r\n中文,42\r\n"
                .as_bytes()
                .to_vec(),
        );
        cx.read_entity(&panel, |panel, _| {
            let doc = panel.document.as_ref().unwrap();
            assert!(!doc.is_paginated());
            let table = doc.table_data().unwrap();
            assert_eq!(table.headers, ["name", "note"]);
            assert_eq!(table.rows.len(), 2);
            assert!(!table.truncated_rows);
        });
        let table_bounds = cx
            .debug_bounds("preview-table")
            .expect("preview-table bounds");
        let scroll_bounds = cx
            .debug_bounds("preview-table-scroll")
            .expect("preview-table-scroll bounds");
        assert!(
            table_bounds.size.height >= gpui::px(50.),
            "horizontal table ScrollArea must preserve height; got {:?}",
            table_bounds.size
        );
        assert!(
            scroll_bounds.size.height >= gpui::px(40.),
            "preview-table-scroll must preserve non-collapsed height; got {:?}",
            scroll_bounds.size
        );
        assert!(cx.debug_bounds("preview-zoom-in").is_none());
    }
    let (panel, cx) =
        open_panel_with_bytes(cx, "tsv", b"a\tb\n1\t2\n".to_vec());
    cx.read_entity(&panel, |panel, _| {
        let doc = panel.document.as_ref().unwrap();
        let table = doc.table_data().unwrap();
        assert_eq!(table.headers, ["a", "b"]);
        assert_eq!(table.rows, vec![vec!["1", "2"]]);
    });
    assert!(cx.debug_bounds("preview-table").is_some());
}

#[gpui::test]
fn code_json_and_error_guards_render_cleanly(cx: &mut TestAppContext) {
    {
        let (panel, cx) =
            open_panel_with_bytes(cx, "json", b"{\"hello\":true}".to_vec());
        cx.read_entity(&panel, |panel, _| {
            let doc = panel.document.as_ref().unwrap();
            assert!(!doc.is_paginated());
            assert!(doc.code_text().unwrap().contains('\n'));
        });
        assert!(cx.debug_bounds("preview-code").is_some());
        assert!(cx.debug_bounds("preview-zoom-in").is_none());
    }
    {
        let (panel, cx) =
            open_panel_with_bytes(cx, "env", b"API_HOST=localhost\n".to_vec());
        cx.read_entity(&panel, |panel, _| {
            let doc = panel.document.as_ref().unwrap();
            assert_eq!(doc.code_text(), Some("API_HOST=localhost\n"));
        });
        assert!(cx.debug_bounds("preview-code").is_some());
    }
    {
        let (panel, cx) =
            open_panel_with_bytes(cx, "txt", b"bad\0binary".to_vec());
        cx.read_entity(&panel, |panel, _| {
            assert!(panel.document.is_none());
            assert_eq!(panel.error, Some("library.error.unsupported"));
        });
    }
    let (panel, cx) =
        open_panel_with_bytes(cx, "rs", vec![b'x'; 1024 * 1024 + 1]);
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.document.is_none());
        assert_eq!(panel.error, Some("library.error.large"));
    });
}

#[gpui::test]
fn large_text_and_markdown_previews_truncate_cleanly_in_lightbox(
    cx: &mut TestAppContext,
) {
    {
        let huge_code = "a".repeat(preview::MAX_DISPLAY_CHARS + 128);
        let (_, cx) = open_panel_with_bytes(cx, "rs", huge_code.into_bytes());
        assert!(cx.debug_bounds("preview-code").is_some());
        assert!(
            cx.debug_bounds("preview-truncated-banner").is_some(),
            "code exceeding MAX_DISPLAY_CHARS must surface truncation banner in Lightbox"
        );
    }
    let huge_md =
        format!("# Big\n\n{}", "字".repeat(preview::MAX_DISPLAY_CHARS + 64));
    let (_, cx) = open_panel_with_bytes(cx, "md", huge_md.into_bytes());
    assert!(cx.debug_bounds("preview-markdown").is_some());
    assert!(
        cx.debug_bounds("preview-truncated-banner").is_some(),
        "markdown exceeding MAX_DISPLAY_CHARS must surface truncation banner in Lightbox"
    );
}

#[gpui::test]
fn preview_modal_shell_centers_and_recomputes_stage_on_resize(
    cx: &mut TestAppContext,
) {
    let (panel, cx) = open_panel_with_bytes(
        cx,
        "pdf",
        include_bytes!(
            "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
        )
        .to_vec(),
    );
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..80 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let callbacks = cx.update(Window::simulate_next_frame);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if callbacks == 0 {
                break;
            }
        }
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };

    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    settle(cx);
    let large_bounds = cx
        .debug_bounds("library-preview-dialog")
        .expect("library-preview-dialog bounds at 1200x800");
    assert!(
        large_bounds.size.width <= px(960.),
        "unexpected wide bounds: {large_bounds:?}"
    );
    assert!(
        large_bounds.left() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
        "wide left inset violated: {large_bounds:?}"
    );
    assert!(
        px(1200.) - large_bounds.right() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
        "wide right inset violated: {large_bounds:?}"
    );
    assert!(
        (large_bounds.left() - (px(1200.) - large_bounds.right())).abs()
            <= px(2.),
        "wide dialog not centered: {large_bounds:?}"
    );
    let large_stage = cx
        .read_entity(&panel, |panel, _| panel.stage_size)
        .expect("measured stage_size at 1200x800");
    let large_zoom = cx.read_entity(&panel, |panel, _| panel.effective_zoom);

    cx.simulate_resize(gpui::size(px(640.), px(520.)));
    settle(cx);
    let compact_bounds = cx
        .debug_bounds("library-preview-dialog")
        .expect("library-preview-dialog bounds at 640x520");
    assert!(
        compact_bounds.left() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
        "compact left inset violated: {compact_bounds:?}"
    );
    assert!(
        px(640.) - compact_bounds.right() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
        "compact right inset violated: {compact_bounds:?}"
    );
    assert!(
        compact_bounds.top() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
        "compact top inset violated: {compact_bounds:?}"
    );
    assert!(
        px(520.) - compact_bounds.bottom()
            >= ui::MODAL_VIEWPORT_INSET - px(0.5),
        "compact bottom inset violated: {compact_bounds:?}"
    );
    let compact_stage = cx
        .read_entity(&panel, |panel, _| panel.stage_size)
        .expect("measured stage_size at 640x520");
    assert!(compact_stage.0 < large_stage.0);
    assert!(compact_stage.1 < large_stage.1);
    assert!(
        cx.read_entity(&panel, |panel, _| panel.effective_zoom) < large_zoom
    );
}

#[gpui::test]
fn fit_mode_skips_premature_frame_one_render_and_fits_without_overflow_scrollbars(
    cx: &mut TestAppContext,
) {
    let (panel, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(ui::ThemeOptions::default(), false, cx);
        PreviewPanel::new(
            LibraryItem {
                id: "preview-fit-test".into(),
                title: "sample.pdf".into(),
                original_name: "sample.pdf".into(),
                description: String::new(),
                category: Category::Document,
                date: String::new(),
                time: String::new(),
                pending: false,
                preview: None,
                size_bytes: None,
                extension: "pdf".into(),
                media_type: None,
                delivered_at_ms: 0,
                delivered_date: String::new(),
                delivered_time: String::new(),
                source_session_id: "session".into(),
                source_title: "Preview test".into(),
                source_deleted: false,
                source_unavailable: false,
                favorite: false,
                availability: ArtifactAvailability::Available,
                override_used: false,
            },
            1,
            I18n::embedded("Flowy"),
            ui,
            cx,
        )
    });
    cx.simulate_resize(gpui::size(px(1100.), px(760.)));
    panel.update(cx, |panel, cx| {
        panel.set_bytes(
            1,
            Ok(include_bytes!(
                "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
            )
            .to_vec()),
            cx,
        );
    });
    // Wait for document load, then reset `stage_size` / render state to
    // exercise the exact frame-1 condition where `dims == Some(...)`,
    // `zoom == None`, and `stage_size == None` before `PrepaintBounds` runs.
    cx.run_until_parked();
    panel.update(cx, |panel, _| {
        panel.stage_size = None;
        panel.zoom = None;
        panel.requested = None;
        panel.render_task = None;
        panel.cache.clear();
    });
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.document.is_some());
        assert!(panel.stage_size.is_none());
        assert!(panel.requested.is_none());
        assert!(panel.render_task.is_none());
    });

    // Frame 1: must NOT fire a premature fallback-sized raster request,
    // while `PrepaintBounds` measures the real inner stage dimensions.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&panel, |panel, _| {
        assert!(
            panel.requested.is_none(),
            "frame 1 must skip premature Fit render before stage_size is measured"
        );
        assert!(
            panel.render_task.is_none(),
            "frame 1 must not spawn a wasted fallback raster task"
        );
        assert!(
            panel.stage_size.is_some(),
            "PrepaintBounds must measure real inner stage size during frame 1"
        );
    });

    // Frame 2+: now that `stage_size` is known, render runs once and the
    // Fit canvas fits cleanly inside the inner scroll viewport with zero
    // overflow scrollbar delta.
    for _ in 0..80 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let callbacks = cx.update(Window::simulate_next_frame);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if callbacks == 0 {
            break;
        }
    }
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    cx.read_entity(&panel, |panel, _| {
        assert!(panel.requested.is_some());
        assert!(!panel.cache.is_empty());
        let max_offset = panel.scroll.max_offset();
        assert!(
            max_offset.x <= px(0.5) && max_offset.y <= px(0.5),
            "Fit mode must not produce overflow scrollbars; got max_offset={max_offset:?}"
        );
    });
    let inner = cx
        .debug_bounds("preview-stage-inner")
        .expect("preview-stage-inner bounds");
    let canvas = cx
        .debug_bounds("preview-fit-canvas")
        .expect("preview-fit-canvas bounds");
    assert!(
        canvas.size.width <= inner.size.width + px(0.5)
            && canvas.size.height <= inner.size.height + px(0.5),
        "Fit canvas {canvas:?} must fit cleanly inside inner viewport {inner:?}"
    );
}
