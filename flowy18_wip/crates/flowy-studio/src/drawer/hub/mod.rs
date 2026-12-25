//! Scoped content search, recent previews and the results collection.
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
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, Window, div, prelude::*, px};

use crate::drawer::workbench::WorkbenchDrawer;
use crate::drawer::{DeliverablesFilterMode, DeliverablesSource, DrawerTabId};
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
    /// Blank tab and full results share one scoped content filter.
    pub fn workbench_hub_view(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let blank = self.drawer_deck.active() == &DrawerTabId::Blank;
        let workspace_items = self.content_files(cx);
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
                (Vec::new(), published, related, count, count)
            } else {
                (
                    feed.failed_verifications().to_vec(),
                    feed.session_artifacts().to_vec(),
                    Vec::new(),
                    feed.latest_deliverable_items().map_or(0, |v| v.len()),
                    feed.all_deliverable_items().map_or(0, |v| v.len()),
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

        let mut filtered_files: Vec<DeliverableItem> = workspace_items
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

        let mut filtered_published: Vec<LibraryItem> = published_items
            .into_iter()
            .filter(|item| artifact_matches_query(item, &query_lower))
            .collect();

        let filtered_related: Vec<LibraryItem> = related_items
            .into_iter()
            .filter(|item| artifact_matches_query(item, &query_lower))
            .collect();

        let search_placeholder = self.t("drawer.content_search");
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
            .child(search_field);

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
        let mut extra_matches = false;
        if blank {
            if !searching {
                root = root.child(self.team_entry(cx)).child(
                    theme::Button::new(
                        "drawer-project-files",
                        self.t("drawer.project_files"),
                    )
                    .on_click(cx.listener(
                        |drawer, _, _, cx| {
                            drawer.pick_drawer_workspace_file(cx);
                        },
                    )),
                );
            }
            if let Some(board) = self.task_board() {
                let project =
                    board.turn_scope.workspace.as_ref().map_or_default(
                        |workspace| {
                            crate::ports::basename(
                                &workspace.root.to_string_lossy(),
                            )
                        },
                    );
                let mut row = 0usize;
                for (index, task) in board.tasks.iter().enumerate() {
                    let title = task
                        .title
                        .clone()
                        .unwrap_or_else(|| self.t("chat.bg_task_fallback"));
                    if searching && title.to_lowercase().contains(&query_lower)
                    {
                        let label = if project.is_empty() {
                            title.clone()
                        } else {
                            format!("{project} · {title}")
                        };
                        let target =
                            crate::drawer::tab_bar_view::TeamTarget::new(
                                board, task, None,
                            );
                        root = root.child(
                            theme::Button::new(
                                ("drawer-task-result", index),
                                label,
                            )
                            .on_click(cx.listener(
                                move |drawer, _, _, cx| {
                                    drawer
                                        .focus_team_target(target.clone(), cx);
                                },
                            )),
                        );
                        extra_matches = true;
                    }
                    for (slot, assignment) in
                        task.assignments.iter().enumerate()
                    {
                        let member = assignment
                            .member
                            .title
                            .clone()
                            .unwrap_or_else(|| self.t("drawer.team"));
                        let conclusion = assignment
                            .conclusion
                            .as_deref()
                            .unwrap_or_default()
                            .trim();
                        if searching {
                            if !member.to_lowercase().contains(&query_lower)
                                && !conclusion
                                    .to_lowercase()
                                    .contains(&query_lower)
                            {
                                continue;
                            }
                        } else if conclusion.is_empty() || row >= 4 {
                            continue;
                        }
                        let label = [
                            project.as_str(),
                            title.as_str(),
                            member.as_str(),
                            conclusion,
                        ]
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                        let target =
                            crate::drawer::tab_bar_view::TeamTarget::new(
                                board,
                                task,
                                Some(assignment),
                            );
                        root = root.child(
                            theme::Button::new(
                                ("drawer-member-result", row),
                                format!("{} · {label}", slot + 1),
                            )
                            .on_click(cx.listener(
                                move |drawer, _, _, cx| {
                                    drawer
                                        .focus_team_target(target.clone(), cx);
                                },
                            )),
                        );
                        row += 1;
                        extra_matches = true;
                    }
                }
            }
            let files = self.recent_files.iter().filter(|(path, source)| {
                self.recent_source_available(path, source, cx)
                    && deliverable_matches_query(path, "", &query_lower)
            });
            for (index, (path, source)) in files.enumerate() {
                if index == 0 {
                    extra_matches = true;
                    root = root.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(self.t("drawer.recent_opened"))
                            .child(
                                theme::Button::new(
                                    "drawer-clear-recent",
                                    self.t("drawer.clear_recent"),
                                )
                                .on_click(
                                    cx.listener(|drawer, _, _, cx| {
                                        drawer.clear_recent_files(cx);
                                    }),
                                ),
                            ),
                    );
                }
                let path = path.clone();
                let source = source.clone();
                root = root.child(
                    theme::Button::new(
                        ("drawer-recent-file", index),
                        crate::ports::basename(&path),
                    )
                    .on_click(cx.listener(
                        move |drawer, _, _, cx| {
                            drawer.reopen_recent_file(&path, &source, cx);
                        },
                    )),
                );
            }
            if !searching
                && (!filtered_files.is_empty()
                    || !filtered_published.is_empty()
                    || !filtered_related.is_empty()
                    || !failed_items.is_empty()
                    || !scoped_undo_targets.is_empty())
            {
                root = root.child(
                    div()
                        .w_full()
                        .debug_selector(|| "drawer-all-results".to_owned())
                        .child(
                            theme::Button::new(
                                "drawer-all-results",
                                self.t("drawer.all_results"),
                            )
                            .full_width()
                            .on_click(cx.listener(
                                |drawer, _, _, cx| {
                                    drawer.set_deliverables_view_scope(
                                        DeliverablesFilterMode::All,
                                        cx,
                                    );
                                    drawer.open_drawer_tab(
                                        DrawerTabId::Deliverables,
                                        cx,
                                    );
                                },
                            )),
                        ),
                );
            }
        }

        if !blank
            && !searching
            && let Some(work) = active_work_scope
        {
            let cleaned = self
                .clean_public_task_title(&work.title, "chat.bg_task_fallback");
            root = root.child(
                div()
                    .id("drawer-work-scope-header")
                    .debug_selector(|| "drawer-work-scope-header".to_owned())
                    .w_full()
                    .px(self.theme.space(8.))
                    .text_size(self.theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.muted())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(crate::selectable::label(cleaned)),
            );
        }

        if !blank && !failed_items.is_empty() && !searching {
            root = root.child(self.failed_verifications_banner(
                &failed_items,
                active_session.as_deref(),
                cx,
            ));
        }

        if blank && !searching {
            filtered_files.truncate(4);
            filtered_published.truncate(4);
        }
        let matched_undo = undo_matching::match_drawer_undo_targets(
            &filtered_files,
            &filtered_published,
            if blank {
                &[]
            } else {
                scoped_undo_targets.as_ref()
            },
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
            || (!blank
                && !is_work_scope
                && !searching
                && (is_snapshot || all_count > 0));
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
                    searching: searching || blank,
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

        if !blank
            && is_work_scope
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
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .text_center()
                            .child(crate::selectable::label(
                                self.hub_labels.work_empty_deliverables.clone(),
                            )),
                    ),
            );
        }

        if !blank && !is_work_scope && !searching {
            root = root.child(self.hub_go_to_library_row(cx));
        }

        if searching
            && !extra_matches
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
                            .text_size(self.theme.caption_size())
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
                    .hover(|style| style.bg(self.theme.hover_bg()))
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
                            .text_size(self.theme.caption_size())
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
}
