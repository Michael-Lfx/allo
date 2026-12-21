//! Pinned Tab 0 Workbench Hub: live search filter, calm borderless Quick
//! Launcher (including the sole Progress Board jump entry in the drawer),
//! on-demand failed verification banner, scope-isolated Deliverables list
//! (`Router` recent deliverables + "Go to library" vs `Work`-only deliverables
//! and authorized related materials), and published artifacts.

mod deliverables;
pub mod scope;
mod undo_matching;
mod works;

pub use scope::{
    DrawerHubLabels, DrawerScope, PreviewKeepTarget, PreviewSourceMeta,
    WorkDrawerScope, matches_preview_for_keep,
};

use std::borrow::Cow;
use std::rc::Rc;

use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, Window, div, prelude::*, px};

use crate::drawer::workbench::WorkbenchDrawer;
use crate::drawer::{DeliverablesSource, DrawerTabId};
use crate::feed::DeliverableItem;
use crate::library::LibraryItem;

/// Background-probed local file health for one workspace deliverable row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIndexStatus {
    Available { len: u64 },
    MissingOrMoved,
}

impl FileIndexStatus {
    #[must_use]
    pub const fn is_missing(self) -> bool {
        matches!(self, Self::MissingOrMoved)
    }

    #[must_use]
    pub const fn len(self) -> Option<u64> {
        match self {
            Self::Available { len } => Some(len),
            Self::MissingOrMoved => None,
        }
    }
}

/// Probes safe local file status in a single `symlink_metadata` pass via the
/// shared [`crate::drawer::probe_file_fingerprint`] helper.
#[must_use]
pub fn probe_file_index_status(path: &str) -> FileIndexStatus {
    match crate::drawer::probe_file_fingerprint(path) {
        Some((_, len)) => FileIndexStatus::Available { len },
        None => FileIndexStatus::MissingOrMoved,
    }
}

#[must_use]
pub fn can_open_deliverable_externally(
    path: &str,
    status: Option<FileIndexStatus>,
) -> bool {
    if status.is_some_and(FileIndexStatus::is_missing) {
        return false;
    }
    flowy_agent::can_open_with_default_app(path)
}

#[must_use]
pub fn deliverable_matches_query(
    path: &str,
    kind_label: &str,
    query_lower: &str,
) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let name = crate::ports::basename(path).to_lowercase();
    let display = crate::ports::display_path_str(path).to_lowercase();
    let kind = kind_label.to_lowercase();
    name.contains(query_lower)
        || display.contains(query_lower)
        || kind.contains(query_lower)
}

fn artifact_matches_query(item: &LibraryItem, query_lower: &str) -> bool {
    query_lower.is_empty()
        || item.title.to_lowercase().contains(query_lower)
        || item.extension.to_lowercase().contains(query_lower)
}

impl WorkbenchDrawer {
    /// Pinned Tab 0 Workbench Hub view.
    pub fn workbench_hub_view(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let workspace_items = self.visible_workspace_deliverables(cx);
        let active_session = self.cached_active_session_id();
        let active_work_scope = self.active_scope.as_work().filter(|_| {
            self.active_scope
                .matches_active_session(active_session.as_deref())
        });
        let is_work_scope = active_work_scope.is_some();
        let (
            failed_items,
            published_items,
            related_items,
            latest_count,
            all_count,
            trace_attention,
        ) = {
            let feed = self.feed.read(cx);
            if let Some(work) = active_work_scope {
                let all_artifacts = feed.artifact_items();
                let (published, related) = scope::filter_work_artifacts(
                    &all_artifacts,
                    &work.root_session_id,
                    &work.work_id,
                    &work.delivered_artifact_ids,
                    &work.authorized_artifact_ids,
                );
                let count = workspace_items.len();
                (
                    Vec::new(),
                    published,
                    related,
                    count,
                    count,
                    feed.has_trace_attention(),
                )
            } else {
                (
                    feed.failed_verifications().to_vec(),
                    feed.session_artifacts().to_vec(),
                    Vec::new(),
                    feed.latest_deliverable_items().map_or(0, |v| v.len()),
                    feed.all_deliverable_items().map_or(0, |v| v.len()),
                    feed.has_trace_attention(),
                )
            }
        };
        let is_snapshot = !is_work_scope
            && matches!(
                self.deliverables,
                Some(DeliverablesSource::TurnSnapshot(_))
            );

        let query = self.drawer_search_query(cx);
        let query_lower = query.trim().to_lowercase();
        let searching = !query_lower.is_empty();

        let filtered_files: Vec<DeliverableItem> = workspace_items
            .into_iter()
            .filter(|item| {
                let kind_label =
                    self.t(crate::file_kind::kind_label_key(&item.entry.path));
                deliverable_matches_query(
                    &item.entry.path,
                    &kind_label,
                    &query_lower,
                )
            })
            .collect();

        let filtered_published: Vec<LibraryItem> = published_items
            .into_iter()
            .filter(|item| artifact_matches_query(item, &query_lower))
            .collect();

        let filtered_related: Vec<LibraryItem> = related_items
            .into_iter()
            .filter(|item| artifact_matches_query(item, &query_lower))
            .collect();

        let search_placeholder = self.t("drawer.search_placeholder");
        let search_field = theme::SearchField::new(
            "drawer-hub-search",
            search_placeholder.clone(),
            self.drawer_search.clone(),
        )
        .placeholder(search_placeholder)
        .size(theme::ControlSize::Medium)
        .quiet()
        .clear_button(
            self.t("library.clear_search"),
            cx.listener(|drawer, _, window, cx| {
                drawer.clear_drawer_search(window, cx);
            }),
        )
        .debug_selector("drawer-hub-search");

        let mut root = div()
            .id("drawer-hub-root")
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(14.))
            .child(self.team_entry(cx))
            .child(search_field);

        if !searching {
            root = root.child(self.hub_context_summary_row(cx)).child(
                self.hub_quick_launcher(
                    active_session.as_deref(),
                    trace_attention,
                    cx,
                ),
            );
            if let Some(work) = active_work_scope {
                let cleaned = self.clean_public_task_title(
                    &work.title,
                    "chat.bg_task_fallback",
                );
                root = root.child(
                    div()
                        .id("drawer-work-scope-header")
                        .debug_selector(|| {
                            "drawer-work-scope-header".to_owned()
                        })
                        .w_full()
                        .px(self.theme.space(8.))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.muted())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(crate::selectable::label(cleaned)),
                );
            }
        }

        if !failed_items.is_empty() && !searching {
            root = root.child(self.failed_verifications_banner(
                &failed_items,
                active_session.as_deref(),
                cx,
            ));
        }

        let raw_undo_targets: &[flowy_studio_ports::UndoTargetSummary] =
            if active_session.is_some()
                && self.undo_targets_loaded
                && self.undo_targets_session_id.as_deref()
                    == active_session.as_deref()
            {
                &self.session_undo_targets
            } else {
                &[]
            };
        let scoped_undo_targets: Cow<
            '_,
            [flowy_studio_ports::UndoTargetSummary],
        > = if let Some(work) = active_work_scope {
            Cow::Owned(
                raw_undo_targets
                    .iter()
                    .filter(|target| target.task_id == work.work_id)
                    .cloned()
                    .collect(),
            )
        } else {
            Cow::Borrowed(raw_undo_targets)
        };
        let matched_undo = undo_matching::match_drawer_undo_targets(
            &filtered_files,
            &filtered_published,
            &scoped_undo_targets,
        );
        let filtered_unmatched_undo: Vec<
            &flowy_studio_ports::UndoTargetSummary,
        > = matched_undo
            .unmatched
            .into_iter()
            .filter(|target| {
                deliverable_matches_query(
                    &target.display_path,
                    "",
                    &query_lower,
                )
            })
            .collect();

        let workspace_root =
            self.cached_workspace_root(active_session.as_deref());
        let stale_deliverable_index =
            undo_matching::match_stale_deliverable_index(
                &filtered_files,
                self.stale_verify_artifact_path.as_deref(),
                workspace_root.as_deref(),
            );

        let show_files = !filtered_files.is_empty()
            || !filtered_unmatched_undo.is_empty()
            || (!is_work_scope && !searching && (is_snapshot || all_count > 0));
        if show_files {
            root = root.child(self.hub_deliverables_section(
                deliverables::HubDeliverablesInput {
                    items: &filtered_files,
                    matched_undo: &matched_undo.by_deliverable,
                    unmatched_undo: &filtered_unmatched_undo,
                    stale_deliverable_index,
                    latest_count,
                    all_count,
                    is_snapshot,
                    searching,
                },
                cx,
            ));
        }

        if !filtered_published.is_empty() {
            root = root.child(self.artifacts_list_section(
                &deliverables::ArtifactSectionIds::PUBLISHED,
                self.t("drawer.section_published"),
                &filtered_published,
                &matched_undo.by_published,
                cx,
            ));
        }

        if !filtered_related.is_empty() {
            root = root.child(self.artifacts_list_section(
                &deliverables::ArtifactSectionIds::RELATED,
                self.hub_labels.related_materials.clone(),
                &filtered_related,
                &[],
                cx,
            ));
        }

        if is_work_scope
            && !searching
            && !show_files
            && filtered_published.is_empty()
            && filtered_related.is_empty()
        {
            root = root.child(
                div()
                    .id("drawer-work-empty")
                    .debug_selector(|| "drawer-work-empty".to_owned())
                    .w_full()
                    .px(self.theme.space(12.))
                    .py(self.theme.space(20.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::folder_open()
                            .size(px(18.))
                            .text_color(self.theme.muted()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .text_center()
                            .child(crate::selectable::label(
                                self.hub_labels.work_empty_deliverables.clone(),
                            )),
                    ),
            );
        }

        if !is_work_scope && !searching {
            root = root.child(self.hub_go_to_library_row(cx));
        }

        if searching
            && filtered_files.is_empty()
            && filtered_published.is_empty()
            && filtered_related.is_empty()
            && filtered_unmatched_undo.is_empty()
        {
            root = root.child(
                div()
                    .w_full()
                    .px(self.theme.space(12.))
                    .py(self.theme.space(24.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::search()
                            .size(px(18.))
                            .text_color(self.theme.muted()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .text_center()
                            .child(crate::selectable::label(
                                self.t("deliverables.empty"),
                            )),
                    ),
            );
        }

        root.into_any_element()
    }

    fn hub_go_to_library_row(&self, cx: &Context<'_, Self>) -> AnyElement {
        let label = self.hub_labels.go_to_library.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(theme::h_divider())
            .child(
                div().w_full().pt(self.theme.space(4.)).child(
                    theme::interactive(
                        "drawer-hub-go-library",
                        label.clone(),
                        &self.theme,
                    )
                    .debug_selector(|| "drawer-hub-go-library".to_owned())
                    .w_full()
                    .min_w_0()
                    .px(self.theme.space(8.))
                    .py(px(7.))
                    .rounded(self.theme.radius_control())
                    .cursor_pointer()
                    .hover(|style| style.bg(self.theme.soft()))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(
                        theme::icons::library()
                            .size(px(14.))
                            .flex_none()
                            .text_color(self.theme.muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(label),
                    )
                    .child(
                        theme::icons::arrow_up_right()
                            .size(px(12.))
                            .flex_none()
                            .text_color(self.theme.muted()),
                    )
                    .on_click(cx.listener(
                        |drawer, _, window, cx| {
                            if let Some(cb) =
                                drawer.on_open_library.as_ref().map(Rc::clone)
                            {
                                cb(window, cx);
                            }
                        },
                    )),
                ),
            )
            .into_any_element()
    }

    fn hub_quick_launcher(
        &self,
        active_session: Option<&str>,
        trace_attention: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let open_file_label = self.t("drawer.quick_open_file");
        let steps_label = self.t("drawer.quick_steps");
        let board_label = self.t("drawer.open_board_full");
        let trace_label = self.t("drawer.quick_trace");

        let launcher_row =
            |id: &'static str,
             label: String,
             icon: theme::icons::Icon,
             trailing_arrow: bool,
             attention: bool,
             debug_tag: Option<&'static str>| {
                let mut row =
                    theme::interactive(id, label.clone(), &self.theme)
                        .w_full()
                        .min_w_0()
                        .px(self.theme.space(8.))
                        .py(px(7.))
                        .rounded(self.theme.radius_control())
                        .cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                        .flex()
                        .items_center()
                        .gap(self.theme.space(8.))
                        .child(
                            icon.size(px(14.))
                                .flex_none()
                                .text_color(self.theme.muted()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(label),
                        )
                        .when(attention, |r| {
                            r.child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(self.theme.status_attention()),
                            )
                        })
                        .when(trailing_arrow, |r| {
                            r.child(
                                theme::icons::arrow_up_right()
                                    .size(px(12.))
                                    .flex_none()
                                    .text_color(self.theme.muted()),
                            )
                        });
                if let Some(tag) = debug_tag {
                    row = row.debug_selector(move || tag.to_owned());
                }
                row
            };

        let open_file_row = launcher_row(
            "drawer-hub-quick-open-file",
            open_file_label,
            theme::icons::folder_open(),
            false,
            false,
            None,
        )
        .on_click(cx.listener(|drawer, _, _, cx| {
            drawer.pick_drawer_workspace_file(cx);
        }));

        let steps_row = launcher_row(
            "drawer-hub-quick-steps",
            steps_label,
            theme::icons::list_check(),
            false,
            false,
            None,
        )
        .on_click(cx.listener(|drawer, _, _, cx| {
            drawer.open_drawer_tab(DrawerTabId::Steps, cx);
        }));

        // THE SOLE Progress Board jump entry in the entire drawer.
        let board_row = launcher_row(
            "drawer-hub-open-board",
            board_label,
            theme::icons::workflow(),
            true,
            false,
            Some("drawer-hub-open-board"),
        )
        .on_click(cx.listener(|_drawer, _, _, cx| {
            cx.emit(crate::drawer::DrawerEvent::OpenBoardForCurrentSession);
        }));

        let trace_row = active_session.map(|sid| {
            let trace_sid = sid.to_owned();
            let initial_filter = if trace_attention {
                crate::ports::TraceFilter::WarnAndError
            } else {
                crate::ports::TraceFilter::All
            };
            launcher_row(
                "drawer-hub-quick-trace",
                trace_label,
                theme::icons::sliders_horizontal(),
                false,
                trace_attention,
                Some("drawer-hub-quick-trace"),
            )
            .on_click(cx.listener(move |_drawer, _, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::Inspect(
                    crate::ports::InspectRequest::Diagnostics {
                        session_id: Some(trace_sid.clone()),
                        sub_view: crate::ports::DiagnosticsSubView::Calls,
                        filter: Some(initial_filter),
                        focus: None,
                    },
                ));
            }))
        });

        div()
            .id("drawer-hub-quick-launcher")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(open_file_row)
            .child(steps_row)
            .child(board_row)
            .children(trace_row)
            .into_any_element()
    }
}
