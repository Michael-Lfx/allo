use super::*;
use crate::model::{ArtifactAvailability, LibrarySort, LibraryView};
use flowy_i18n::Locale;
use gpui::{Focusable, TestAppContext, VisualTestContext, px};

struct LibraryHarness {
    panel: Entity<LibraryPanel>,
    _panel_sub: Subscription,
    visible: bool,
}

impl LibraryHarness {
    fn new(cx: &mut Context<'_, Self>) -> Self {
        let mut items: Vec<LibraryItem> = serde_json::from_str(include_str!(
            "../../../flowy-studio/examples/fixtures/library.json"
        ))
        .expect("the isolated library fixture must parse");
        for (index, item) in items.iter_mut().enumerate() {
            item.delivered_at_ms = (100 - index as u64) * 60_000;
            item.source_session_id = "fixture-session".into();
            item.source_title = item.description.clone();
            item.extension = item.title.rsplit_once('.').map_or_else(
                || {
                    if item.category == Category::Slides {
                        "pptx".into()
                    } else {
                        String::new()
                    }
                },
                |(_, ext)| ext.to_lowercase(),
            );
        }
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        let panel = cx.new(|cx| {
            let mut panel = LibraryPanel::new(items, i18n, ui, cx);
            panel.use_internal_previews();
            panel
        });
        let panel_sub =
            cx.subscribe(&panel, |host, _, event: &LibraryEvent, cx| {
                match event {
                    LibraryEvent::ReadPreviewRequested {
                        artifact_id,
                        request_id,
                    } => {
                        let bytes = include_bytes!(
                            "../../../flowy-studio/examples/fixtures/preview/sample.pdf"
                        )
                        .to_vec();
                        host.panel.update(cx, |panel, cx| {
                            panel.set_preview_bytes(
                                artifact_id,
                                *request_id,
                                Ok(bytes),
                                cx,
                            );
                        });
                    }
                    LibraryEvent::SetFavoriteRequested {
                        artifact_id,
                        favorite,
                    } => {
                        host.panel.update(cx, |panel, cx| {
                            panel.model.set_favorite(artifact_id, *favorite);
                            // Mirror the real host: confirming the change
                            // ends the pending state.
                            panel.set_status(None, cx);
                            cx.notify();
                        });
                    }
                    _ => {}
                }
                cx.notify();
            });
        Self {
            panel,
            _panel_sub: panel_sub,
            visible: true,
        }
    }
}

impl Render for LibraryHarness {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.panel
            .update(cx, |panel, cx| panel.sync_overlays(window, cx));
        div()
            .size_full()
            .when(self.visible, |root| root.child(self.panel.clone()))
    }
}

fn draw(cx: &mut VisualTestContext) {
    // Overlay focus is deferred until paint, and popovers need the prior
    // trigger measurement. Drive the executor and native frame callbacks
    // together rather than reading the first transitional tree.
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    cx.run_until_parked();
}

/// `VisualTestContext::debug_bounds` only accepts `&'static str`, so ids
/// built from fixture data are leaked for the rest of the test process.
fn static_selector(selector: &str) -> &'static str {
    Box::leak(selector.to_owned().into_boxed_str())
}

/// Whether the last frame painted the control a `.debug_selector` named.
fn painted(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(static_selector(selector)).is_some()
}

fn control_bounds(
    cx: &mut VisualTestContext,
    selector: &str,
) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(static_selector(selector))
        .unwrap_or_else(|| panic!("missing painted control {selector:?}"))
}

/// Clicks the painted control named `selector`.
///
/// `gpui_pre` exposes no accessibility tree to tests, so the controls are
/// activated through the same pointer dispatch a platform click uses.
fn activate(cx: &mut VisualTestContext, selector: &str) {
    draw(cx);
    let bounds = control_bounds(cx, selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    draw(cx);
}

fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = gpui::Keystroke::parse(key).expect("valid test keystroke");
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    draw(cx);
}

#[test]
fn file_icons_follow_the_parent_file_type_assets() {
    let records: Vec<LibraryItem> = serde_json::from_str(include_str!(
        "../../../flowy-studio/examples/fixtures/library.json"
    ))
    .expect("the isolated library fixture must parse");
    let expected = [
        ("1104-byd-presentation", FileKind::Presentation),
        ("1104-dew-stone-hero", FileKind::Image),
        ("1020-07-level-guide", FileKind::Pdf),
        ("1020-06-balancing", FileKind::Spreadsheet),
        ("1020-08-preview-video", FileKind::Video),
        ("1020-09-game-audio", FileKind::Audio),
        ("1020-11-sprite-package", FileKind::Archive),
    ];
    for (id, icon) in expected {
        let item = records
            .iter()
            .find(|item| item.id == id)
            .expect("fixture item");
        assert_eq!(file_kind_for_library_item(item), Some(icon));
    }
    let website = records
        .iter()
        .find(|item| item.category == Category::Website)
        .expect("website fixture item");
    assert_eq!(file_kind_for_library_item(website), None);
}

#[gpui::test]
fn file_controls_emit_host_actions_without_launching_or_bubbling(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let _subscription = host.update(cx, |_, cx| {
        cx.subscribe(&panel, move |_, _, event: &LibraryEvent, _| {
            captured.lock().unwrap().push(event.clone());
        })
    });
    let (id, _title) = cx.read_entity(&panel, |panel, _| {
        (
            panel.model.items[0].id.clone(),
            panel.model.items[0].title.clone(),
        )
    });
    draw(cx);
    // The library offers no upload control: a file row exposes its own
    // preview target and the "More actions" menu, nothing else.
    assert!(painted(cx, &format!("library-row-{id}")));
    assert!(painted(cx, &format!("library-more-{id}")));
    panel.update(cx, |panel, _| {
        panel.model.items[0].extension = "pdf".into();
    });
    activate(cx, &format!("library-more-{id}"));
    activate(cx, "library-menu-open-default");
    cx.read_entity(&panel, |panel, _| assert!(panel.preview.is_none()));
    activate(cx, &format!("library-row-{id}"));
    activate(cx, "preview-open-default");
    let open_events: Vec<_> = events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| {
            matches!(event, LibraryEvent::OpenWithDefaultRequested(_))
        })
        .cloned()
        .collect();
    assert_eq!(open_events.len(), 2);
    for event in open_events {
        assert!(
            matches!(event, LibraryEvent::OpenWithDefaultRequested(value) if value == id)
        );
    }
}

#[gpui::test]
fn production_preview_routes_to_host_with_stable_artifact_id(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let _subscription = host.update(cx, |_, cx| {
        cx.subscribe(&panel, move |_, _, event: &LibraryEvent, _| {
            captured.lock().unwrap().push(event.clone());
        })
    });
    let (id, _title) = panel.update(cx, |panel, _| {
        panel.internal_previews = false;
        let item = &panel.model.items[0];
        (item.id.clone(), item.title.clone())
    });
    draw(cx);
    activate(cx, &format!("library-row-{id}"));
    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[LibraryEvent::PreviewRequested(id.clone())]
    );

    // If a popup is open when production `preview_item` fires (e.g. from an
    // item menu action), the popup must still be cleared before returning.
    activate(cx, "library-sort");
    assert!(painted(cx, "library-sort-newest"));
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.preview_item(&id, window, cx));
    });
    draw(cx);
    assert_eq!(events.lock().unwrap().len(), 2);
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.preview.is_none());
        assert!(panel.preview_view.is_none());
        assert!(
            panel.popup.is_none(),
            "production preview_item must clear active popup before early return"
        );
        assert!(panel.popup_scope().is_none());
    });
}

#[gpui::test]
fn toolbar_actions_remain_reachable_in_narrow_content(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    // A real 800px app window also contains the dock; exercise its smaller
    // content width instead of testing a full-width library in isolation.
    cx.simulate_resize(gpui::size(px(560.), px(600.)));
    draw(cx);
    let top_bar = control_bounds(cx, "library-top-bar");
    assert!(
        (f32::from(top_bar.size.height) - theme::TOP_BAR_HEIGHT).abs() < 1.0,
        "standalone library-top-bar must be 44px tall: {top_bar:?}"
    );
    for selector in ["library-sort", "library-view-grid", "library-view-list"] {
        let bounds = control_bounds(cx, selector);
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(560.),
            "{selector} exceeds narrow content: {bounds:?}"
        );
        assert!(
            bounds.top() >= top_bar.top()
                && bounds.bottom() <= top_bar.bottom(),
            "{selector} clipped outside 44px library-top-bar {top_bar:?}: {bounds:?}"
        );
    }
    for selector in ["library-search", "library-favorites"] {
        let bounds = control_bounds(cx, selector);
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(560.),
            "{selector} exceeds narrow content: {bounds:?}"
        );
        assert!(
            bounds.top() >= top_bar.bottom() && bounds.bottom() <= px(600.),
            "{selector} overlaps top bar {top_bar:?}: {bounds:?}"
        );
    }
    activate(cx, "library-favorites");
    cx.read_entity(&panel, |panel, _| assert!(panel.model.favorites_only));
}

#[gpui::test]
fn leaving_and_returning_keeps_library_scroll_and_view_state(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    cx.simulate_resize(gpui::size(px(800.), px(600.)));
    draw(cx);
    panel.update(cx, |panel, cx| {
        panel.model.sort = LibrarySort::Oldest;
        panel.scroll.set_offset(gpui::point(px(0.), px(-180.)));
        cx.notify();
    });
    draw(cx);
    let before = cx.read_entity(&panel, |panel, _| panel.scroll.offset());
    assert!(before.y < px(0.));
    host.update(cx, |host, cx| {
        host.visible = false;
        cx.notify();
    });
    draw(cx);
    host.update(cx, |host, cx| {
        host.visible = true;
        cx.notify();
    });
    draw(cx);
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.scroll.offset(), before);
        assert_eq!(panel.model.sort, LibrarySort::Oldest);
    });
}

#[gpui::test]
fn load_error_and_empty_library_have_distinct_empty_states(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    panel.update(cx, |panel, cx| {
        panel.set_items(Vec::new(), cx);
        panel.set_status(Some("library.error.catalog"), cx);
    });
    draw(cx);
    assert!(
        !painted(cx, "library-start-conversation"),
        "a catalog error must not offer the first-run empty state"
    );
    panel.update(cx, |panel, cx| panel.set_status(None, cx));
    draw(cx);
    assert!(
        painted(cx, "library-start-conversation"),
        "an empty library offers the first-run empty state"
    );
    panel.update(cx, |panel, cx| panel.set_loading(true, cx));
    draw(cx);
    assert!(
        !painted(cx, "library-start-conversation"),
        "a loading library must not offer the first-run empty state"
    );
}

#[gpui::test]
fn load_states_show_skeleton_retry_and_non_blocking_refresh_notice(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let _subscription = host.update(cx, |_, cx| {
        cx.subscribe(&panel, move |_, _, event: &LibraryEvent, _| {
            captured.lock().unwrap().push(event.clone());
        })
    });
    let first_row = "library-row-1104-byd-presentation";

    // First load in progress: skeleton, no error, no first-run state.
    panel.update(cx, |panel, cx| {
        panel.set_items(Vec::new(), cx);
        panel.set_loading(true, cx);
    });
    draw(cx);
    assert!(painted(cx, "library-loading"));
    assert!(!painted(cx, "library-load-error"));
    assert!(!painted(cx, "library-start-conversation"));

    // First load failed: the content area owns the error and its retry.
    panel.update(cx, |panel, cx| {
        panel.set_loading(false, cx);
        panel.set_status(Some("library.error.catalog"), cx);
    });
    draw(cx);
    assert!(painted(cx, "library-load-error"));
    assert!(painted(cx, "library-retry"));
    assert!(!painted(cx, "library-status"));
    activate(cx, "library-retry");
    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[LibraryEvent::RetryLoadRequested]
    );

    // A failed refresh keeps the existing list and shows a banner.
    let items: Vec<LibraryItem> = serde_json::from_str(include_str!(
        "../../../flowy-studio/examples/fixtures/library.json"
    ))
    .expect("the isolated library fixture must parse");
    panel.update(cx, |panel, cx| {
        panel.set_items(items, cx);
        panel.set_status(Some("library.error.catalog"), cx);
    });
    draw(cx);
    assert!(painted(cx, "library-status"));
    assert!(painted(cx, "library-retry"));
    assert!(
        !painted(cx, "library-load-error"),
        "a refresh failure must not replace the existing list"
    );
    assert!(painted(cx, first_row), "existing rows stay visible");
}

#[gpui::test]
fn real_pdf_preview_opens_navigates_and_closes(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let (id, _title) = cx.read_entity(&panel, |panel, _| {
        let item = &panel.model.items[0];
        (item.id.clone(), item.title.clone())
    });
    panel.update(cx, |panel, _| {
        panel.model.items[0].extension = "pdf".into();
    });
    activate(cx, &format!("library-row-{id}"));
    draw(cx);
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.preview.as_ref(), Some(&id));
    });
    activate(cx, "preview-next");
    activate(cx, "preview-previous");
    activate(cx, "preview-zoom-in");
    activate(cx, "preview-fit");
    press(cx, "escape");
    draw(cx);
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.preview.is_none());
        assert!(panel.preview_view.is_none());
    });
    let expected_focus =
        cx.read_entity(&panel, |panel, _| panel.item_focus[&id].clone());
    cx.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(expected_focus));
    });
}

#[gpui::test]
fn close_loading_preview_discards_late_completion(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            let id = panel.model.items[0].id.clone();
            panel.model.items[0].extension = "pdf".into();
            panel.preview_item(&id, window, cx);
            panel.preview = None;
            cx.notify();
        });
    });
    draw(cx);
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.preview.is_none());
        assert!(panel.preview_view.is_none());
    });
}

#[gpui::test]
fn category_grid_toggle_and_typed_query_compose(cx: &mut TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let id = cx.read_entity(&panel, |panel, _| panel.model.items[0].id.clone());
    activate(cx, &format!("library-filter-{}", Category::Image.key()));
    activate(cx, "library-view-grid");
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.model.category, Category::Image);
        assert_eq!(panel.model.view, LibraryView::Grid);
    });
    cx.update(|window, cx| {
        let focus = panel
            .read(cx)
            .query_state()
            .expect("library search input")
            .read(cx)
            .focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("dew-stone");
    draw(cx);
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(
            panel
                .query_state()
                .expect("library search input")
                .read(cx)
                .value()
                .to_string(),
            "dew-stone"
        );
        let query = panel
            .query_state()
            .expect("library search input")
            .read(cx)
            .value()
            .to_string();
        let results = panel.model.filtered(&query);
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|item| item.category == Category::Image));
    });
    activate(cx, "library-view-list");
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(panel.model.view, LibraryView::List);
        assert_eq!(panel.model.category, Category::Image);
        assert_eq!(
            panel
                .query_state()
                .expect("library search input")
                .read(cx)
                .value()
                .to_string(),
            "dew-stone"
        );
    });
    activate(cx, &format!("library-filter-{}", Category::Document.key()));
    cx.read_entity(&panel, |panel, cx| {
        let query = panel
            .query_state()
            .expect("library search input")
            .read(cx)
            .value()
            .to_string();
        assert_eq!(panel.model.filtered(&query).len(), 0);
    });
    assert!(
        !painted(cx, &format!("library-more-{id}")),
        "an empty result must not retain file row actions"
    );
}

#[gpui::test]
fn item_menu_actions_toggle_favorites_and_escape_closes_menu(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    // The fixture's first row; its menu drives the assertions below.
    let item_id = "1104-byd-presentation";
    let more = format!("library-more-{item_id}");
    activate(cx, "library-sort");
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.popup, Some(Popup::Sort));
    });
    activate(cx, "library-sort-oldest");
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.model.sort, LibrarySort::Oldest);
        assert!(panel.popup.is_none());
        let rows = panel.model.filtered("");
        assert!(rows.windows(2).all(|pair| pair[0].date <= pair[1].date));
    });
    activate(cx, "library-sort");
    activate(cx, "library-sort-newest");
    activate(cx, &more);
    // The row menu keeps one stable top-to-bottom order; `control_bounds`
    // also proves every documented action is reachable.
    let menu_rows = [
        "library-menu-save-as",
        "library-menu-open-default",
        "library-menu-locate-source",
        "library-menu-favorite",
    ];
    let order: Vec<_> = menu_rows
        .into_iter()
        .map(|selector| control_bounds(cx, selector).origin.y)
        .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "row menu order changed: {order:?}"
    );
    cx.read_entity(&panel, |panel, _| {
        assert!(matches!(panel.popup, Some(Popup::Item { .. })));
    });
    activate(cx, "library-menu-favorite");
    cx.read_entity(&panel, |panel, cx| {
        assert!(panel.model.is_favorite(item_id));
        assert!(panel.popup.is_none());
        assert!(!panel.ui.overlays.read(cx).modal_active());
    });
    activate(cx, &more);
    activate(cx, "library-menu-favorite");
    cx.read_entity(&panel, |panel, cx| {
        assert!(!panel.model.is_favorite(item_id));
        assert!(panel.popup.is_none());
        assert!(!panel.ui.overlays.read(cx).modal_active());
    });
    activate(cx, "library-sort");
    press(cx, "escape");
    cx.read_entity(&panel, |panel, _| assert!(panel.popup.is_none()));
}

#[gpui::test]
fn panel_owns_filter_sort_view_and_localized_labels(
    cx: &mut gpui::TestAppContext,
) {
    let panel = cx.new(|cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        LibraryPanel::new(Vec::new(), I18n::embedded("Flowy"), ui, cx)
    });
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.model.category, Category::All);
        assert_eq!(panel.model.view, LibraryView::List);
        assert_eq!(panel.model.sort, LibrarySort::Newest);
        panel.model.category = Category::Image;
        panel.model.view = LibraryView::Grid;
        panel.model.sort = LibrarySort::Name;
        let file = LibraryItem {
            id: "existing".to_owned(),
            title: "File without an extension".to_owned(),
            original_name: "source-file".to_owned(),
            description: "/private/folder".to_owned(),
            category: Category::Image,
            date: String::new(),
            time: String::new(),
            pending: false,
            preview: None,
            size_bytes: Some(2048),
            extension: String::new(),
            media_type: None,
            delivered_at_ms: 0,
            delivered_date: String::new(),
            delivered_time: String::new(),
            source_session_id: String::new(),
            source_title: String::new(),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: ArtifactAvailability::Available,
            override_used: false,
        };
        let mut english = I18n::embedded("Flowy");
        english.set_locale(Locale::En);
        panel.set_i18n(english, cx);
        assert_eq!(panel.t("library.search"), "Search files");
        assert_eq!(panel.item_description(&file), "Images · 2.0 KiB");
        let mut chinese = I18n::embedded("Flowy");
        chinese.set_locale(Locale::ZhCn);
        panel.set_i18n(chinese, cx);
        assert_eq!(panel.t("library.search"), "搜索文件");
        assert_eq!(panel.item_description(&file), "图片 · 2.0 KiB");
        assert_eq!(panel.model.category, Category::Image);
        assert_eq!(panel.model.view, LibraryView::Grid);
        assert_eq!(panel.model.sort, LibrarySort::Name);
    });
}

#[gpui::test]
fn grid_more_menu_anchors_to_card_trigger_and_missing_item_hides_save_as(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let item_id = "1104-byd-presentation";
    let more = format!("library-more-{item_id}");

    activate(cx, "library-view-grid");
    activate(cx, &more);
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.popup,
            Some(Popup::Item {
                id: item_id.to_owned(),
                anchor_id: SharedString::from(format!(
                    "library-card-more-{item_id}"
                )),
            })
        );
    });
    assert!(painted(cx, "library-menu-save-as"));

    // Missing artifacts must not expose a dead Save As action; they keep
    // source-session recovery and favorite controls.
    panel.update(cx, |panel, cx| {
        let item = panel
            .model
            .items
            .iter_mut()
            .find(|i| i.id == item_id)
            .unwrap();
        item.availability = ArtifactAvailability::Missing;
        cx.notify();
    });
    draw(cx);
    assert!(!painted(cx, "library-menu-save-as"));
    assert!(!painted(cx, "library-menu-open-default"));
    assert!(painted(cx, "library-menu-locate-source"));
    assert!(painted(cx, "library-menu-favorite"));

    // Removing the open menu's target via `set_items` must close the popup
    // so `OverlayHost` never remains trapped on an unrendered menu scope.
    panel.update(cx, |panel, cx| {
        let remaining: Vec<_> = panel
            .model
            .items
            .iter()
            .filter(|i| i.id != item_id)
            .cloned()
            .collect();
        panel.set_items(remaining, cx);
    });
    draw(cx);
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.popup.is_none());
        assert!(panel.popup_scope().is_none());
    });
}

#[gpui::test]
fn grid_card_more_trigger_stays_top_right_inside_card(cx: &mut TestAppContext) {
    let (_host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let item_id = "1104-byd-presentation";
    activate(cx, "library-view-grid");
    draw(cx);
    let card = control_bounds(cx, &format!("library-card-{item_id}"));
    let more = control_bounds(cx, &format!("library-more-{item_id}"));
    assert!(
        more.left() >= card.left()
            && more.right() <= card.right()
            && more.top() >= card.top()
            && more.bottom() <= card.bottom(),
        "more trigger {more:?} escaped card {card:?}"
    );
    assert!(
        more.center().x > card.center().x && more.center().y < card.center().y,
        "expected more trigger {more:?} in top-right quadrant of {card:?}"
    );
}

#[gpui::test]
fn library_send_to_composer_gates_on_availability_and_emits_without_preview(
    cx: &mut TestAppContext,
) {
    let (host, cx) = cx.add_window_view(|_, cx| LibraryHarness::new(cx));
    let panel = cx.read_entity(&host, |host, _| host.panel.clone());
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let _sub = host.update(cx, |_, cx| {
        cx.subscribe(&panel, move |_, _, event: &LibraryEvent, _| {
            captured
                .lock()
                .expect("capture library events")
                .push(event.clone());
        })
    });

    let avail_id = "avail-item";
    let missing_id = "missing-item";
    let corrupt_id = "corrupt-item";
    panel.update(cx, |panel, cx| {
        let base = panel.model.items.first().expect("fixture has item").clone();
        let mut avail = base.clone();
        avail.id = avail_id.to_owned();
        avail.availability = ArtifactAvailability::Available;
        let mut missing = base.clone();
        missing.id = missing_id.to_owned();
        missing.availability = ArtifactAvailability::Missing;
        let mut corrupt = base;
        corrupt.id = corrupt_id.to_owned();
        corrupt.availability = ArtifactAvailability::Corrupt;
        panel.set_items(vec![avail, missing, corrupt], cx);
    });
    draw(cx);

    assert!(painted(cx, &format!("library-send-{avail_id}")));
    assert!(!painted(cx, &format!("library-send-{missing_id}")));
    assert!(!painted(cx, &format!("library-send-{corrupt_id}")));

    activate(cx, &format!("library-send-{avail_id}"));
    let list = events.lock().expect("read captured events").clone();
    assert_eq!(
        list,
        vec![LibraryEvent::SendToComposerRequested(avail_id.to_owned())],
        "row send button must stop propagation and emit SendToComposerRequested only"
    );

    // Grid view mirrors exact Available-only gating.
    activate(cx, "library-view-grid");
    draw(cx);
    assert!(painted(cx, &format!("library-card-send-{avail_id}")));
    assert!(!painted(cx, &format!("library-card-send-{missing_id}")));
    assert!(!painted(cx, &format!("library-card-send-{corrupt_id}")));
}

#[gpui::test]
fn preview_panel_hides_send_to_composer_when_disabled_and_emits_when_enabled(
    cx: &mut TestAppContext,
) {
    let items: Vec<LibraryItem> = serde_json::from_str(include_str!(
        "../../../flowy-studio/examples/fixtures/library.json"
    ))
    .expect("fixture json");
    let mut item = items.into_iter().next().expect("fixture item");
    item.availability = ArtifactAvailability::Available;

    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let (preview_enabled, vcx_enabled) = cx.add_window_view({
        let item = item.clone();
        move |_, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            PreviewPanel::new(item, 1, I18n::embedded("Flowy"), ui, cx)
                .with_send_to_composer(true)
        }
    });
    vcx_enabled.update(|_, cx| {
        cx.subscribe(&preview_enabled, move |_, ev: &PreviewEvent, _| {
            captured.lock().expect("lock").push(ev.clone());
        })
        .detach();
    });
    draw(vcx_enabled);
    assert!(
        painted(vcx_enabled, "preview-send-to-composer"),
        "enabled Lightbox must render preview-send-to-composer"
    );
    activate(vcx_enabled, "preview-send-to-composer");
    assert!(
        events
            .lock()
            .expect("lock")
            .iter()
            .any(|ev| matches!(ev, PreviewEvent::SendToComposer)),
        "clicking preview-send-to-composer must emit PreviewEvent::SendToComposer"
    );

    let (_preview_disabled, vcx_disabled) = cx.add_window_view(move |_, cx| {
        let ui =
            theme::UiContext::new(theme::ThemeOptions::default(), false, cx);
        PreviewPanel::new(item, 2, I18n::embedded("Flowy"), ui, cx)
            .with_send_to_composer(false)
    });
    draw(vcx_disabled);
    assert!(
        !painted(vcx_disabled, "preview-send-to-composer"),
        "Lightbox opened from composer tray must hide preview-send-to-composer"
    );
}

#[gpui::test]
fn pre_render_content_and_summary_do_not_panic_before_query_init(
    cx: &mut gpui::TestAppContext,
) {
    let item = LibraryItem {
        id: "pre-render-item".to_owned(),
        title: "Report.pdf".to_owned(),
        original_name: "Report.pdf".to_owned(),
        description: "/private/folder".to_owned(),
        category: Category::Document,
        date: String::new(),
        time: String::new(),
        pending: false,
        preview: None,
        size_bytes: Some(1024),
        extension: "pdf".to_owned(),
        media_type: None,
        delivered_at_ms: 0,
        delivered_date: String::new(),
        delivered_time: String::new(),
        source_session_id: String::new(),
        source_title: String::new(),
        source_deleted: false,
        source_unavailable: false,
        favorite: false,
        availability: ArtifactAvailability::Available,
        override_used: false,
    };
    let panel = cx.new(|cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        LibraryPanel::new(vec![item], I18n::embedded("Flowy"), ui, cx)
    });
    panel.update(cx, |panel, cx| {
        assert!(panel.query_state().is_none());
        let _ = panel.content(cx);
        assert!(panel.result_summary(cx).is_some());
    });
}
