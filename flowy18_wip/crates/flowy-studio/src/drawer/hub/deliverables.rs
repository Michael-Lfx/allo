//! Workspace deliverables section, hover-floating deliverable rows, and
//! published artifacts section for the Workbench Hub tab.

use flowy_studio_ports::UndoTargetSummary;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use super::{FileIndexStatus, can_open_deliverable_externally};
use crate::drawer::shell_view::{
    DrawerCollapsibleReveal, effective_motion_policy,
};
use crate::drawer::workbench::WorkbenchDrawer;
use crate::drawer::{
    DeliverablesFilterMode, format_file_size, short_parent_path,
};
use crate::feed::{DeliverableItem, DeliverableVerifyBadge};
use crate::library::{ArtifactAvailability, LibraryItem};

const HUB_VISIBLE_FILES: usize = 4;

pub(super) struct ArtifactSectionIds {
    pub(super) row: &'static str,
    pub(super) save: &'static str,
    pub(super) undo: &'static str,
    pub(super) group: &'static str,
}

impl ArtifactSectionIds {
    pub(super) const PUBLISHED: Self = Self {
        row: "drawer-artifact",
        save: "drawer-artifact-save",
        undo: "drawer-art-undo",
        group: "drawer-art",
    };

    pub(super) const RELATED: Self = Self {
        row: "drawer-related",
        save: "drawer-related-save",
        undo: "drawer-rel-undo",
        group: "drawer-rel",
    };
}

pub(super) struct HubDeliverablesInput<'a> {
    pub(super) items: &'a [DeliverableItem],
    pub(super) matched_undo: &'a [Option<&'a UndoTargetSummary>],
    pub(super) unmatched_undo: &'a [&'a UndoTargetSummary],
    pub(super) stale_deliverable_index: Option<usize>,
    pub(super) latest_count: usize,
    pub(super) all_count: usize,
    pub(super) is_snapshot: bool,
    pub(super) searching: bool,
}

impl WorkbenchDrawer {
    pub(super) fn hub_deliverables_section(
        &self,
        input: HubDeliverablesInput<'_>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let HubDeliverablesInput {
            items,
            matched_undo,
            unmatched_undo,
            stale_deliverable_index,
            latest_count,
            all_count,
            is_snapshot,
            searching,
        } = input;
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let show_scope_toggle =
            !searching && (all_count > latest_count || is_snapshot);

        let scope_control = show_scope_toggle.then(|| {
            theme::SegmentedControl::new("drawer-hub-scope-seg", &self.theme)
                .option(
                    theme::SegmentedOption::new(
                        "deliverables-scope-latest",
                        self.t("drawer.scope_latest"),
                    )
                    .selected(
                        !is_snapshot
                            && self.deliverables_view_scope
                                == DeliverablesFilterMode::Latest,
                    )
                    .on_click(cx.listener(
                        |drawer, _, _, cx| {
                            drawer.set_deliverables_view_scope(
                                DeliverablesFilterMode::Latest,
                                cx,
                            );
                        },
                    )),
                )
                .option(
                    theme::SegmentedOption::new(
                        "deliverables-scope-all",
                        self.tf(
                            "drawer.scope_all",
                            &[("count", &all_count.to_string())],
                        ),
                    )
                    .selected(
                        !is_snapshot
                            && self.deliverables_view_scope
                                == DeliverablesFilterMode::All,
                    )
                    .on_click(cx.listener(
                        |drawer, _, _, cx| {
                            drawer.set_deliverables_view_scope(
                                DeliverablesFilterMode::All,
                                cx,
                            );
                        },
                    )),
                )
        });

        let mut section = div()
            .id("drawer-hub-deliverables")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(theme::h_divider())
            .child(
                div()
                    .w_full()
                    .pt(self.theme.space(6.))
                    .pb(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("drawer.section_deliverables"),
                            )),
                    )
                    .children(scope_control),
            );

        let split_at = if searching {
            items.len()
        } else {
            items.len().min(HUB_VISIBLE_FILES)
        };

        for (index, item) in items[..split_at].iter().enumerate() {
            let undo = matched_undo.get(index).copied().flatten();
            let is_stale_verified = stale_deliverable_index == Some(index);
            section = section.child(self.render_deliverable_row(
                index,
                item,
                undo,
                is_stale_verified,
                cx,
            ));
        }

        if split_at < items.len() {
            let overflow = &items[split_at..];
            let mut overflow_col = div().w_full().flex().flex_col().gap(px(2.));
            for (offset, item) in overflow.iter().enumerate() {
                let row_idx = split_at + offset;
                let undo = matched_undo.get(row_idx).copied().flatten();
                let is_stale_verified =
                    stale_deliverable_index == Some(row_idx);
                overflow_col = overflow_col.child(self.render_deliverable_row(
                    row_idx,
                    item,
                    undo,
                    is_stale_verified,
                    cx,
                ));
            }
            let estimated_h = ((overflow.len() as f32) * 44.0).min(240.0);
            section = section.child(DrawerCollapsibleReveal {
                state_key: "drawer-hub-files-overflow-h".into(),
                reveal_id: "drawer-hub-files-overflow".into(),
                expanded: self.drawer_files_expanded,
                estimated_height: estimated_h,
                policy,
                content: overflow_col.into_any_element(),
            });

            let toggle_label = if self.drawer_files_expanded {
                self.t("drawer.collapse")
            } else {
                self.tf(
                    "drawer.view_all",
                    &[("count", &items.len().to_string())],
                )
            };
            section = section.child(
                theme::interactive(
                    "drawer-hub-files-toggle",
                    toggle_label.clone(),
                    &self.theme,
                )
                .w_full()
                .px(self.theme.space(8.))
                .py(px(5.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(crate::motion::rotating_chevron(
                    "drawer-hub-files-chevron",
                    self.drawer_files_expanded,
                    px(12.),
                    policy,
                ))
                .child(toggle_label)
                .on_click(cx.listener(|drawer, _, _, cx| {
                    drawer.toggle_drawer_files_expanded(cx);
                })),
            );
        }

        for (index, target) in unmatched_undo.iter().enumerate() {
            section = section
                .child(self.render_unmatched_undo_row(index, target, cx));
        }

        section.into_any_element()
    }

    fn render_undo_button(
        &self,
        id: (&'static str, u64),
        debug_tag: String,
        target_name: &str,
        target: &UndoTargetSummary,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let undo_label = self.t("verify.summary.undo");
        let a11y_label = self.tf(
            "a11y.task_action_titled",
            &[("action", undo_label.as_str()), ("title", target_name)],
        );
        let task_id = target.task_id.clone();
        let target_wal_seq = target.target_wal_seq;
        let btn = theme::Button::new(id, undo_label)
            .a11y_label(a11y_label)
            .variant(theme::ControlVariant::Secondary)
            .size(theme::ControlSize::Small)
            .disabled(self.undo_in_flight)
            .loading(self.undo_in_flight)
            .on_click(cx.listener(move |drawer, _, _, cx| {
                cx.stop_propagation();
                if drawer.undo_in_flight {
                    return;
                }
                cx.emit(crate::drawer::DrawerEvent::UndoVerifiedMutation {
                    task_id: task_id.clone(),
                    target_wal_seq,
                });
            }));
        div()
            .flex_none()
            .debug_selector(move || debug_tag)
            .child(btn)
            .into_any_element()
    }

    fn render_unmatched_undo_row(
        &self,
        index: usize,
        target: &UndoTargetSummary,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let name = crate::ports::basename(&target.display_path);
        let show_full_sub =
            !target.display_path.is_empty() && target.display_path != name;
        let icon = crate::file_kind::from_path(&target.display_path)
            .map_or_else(
                || {
                    theme::icons::file_text()
                        .size(px(16.))
                        .text_color(self.theme.muted())
                        .into_any_element()
                },
                |kind| {
                    flowy_library::file_kind_icon(kind)
                        .size(px(18.))
                        .into_any_element()
                },
            );
        let undo_btn = self.render_undo_button(
            ("drawer-wal-undo", index as u64),
            format!("drawer-wal-undo-{index}"),
            &target.display_path,
            target,
            cx,
        );
        div()
            .id(("drawer-wal-row", index as u64))
            .debug_selector(move || format!("drawer-wal-row-{index}"))
            .w_full()
            .min_w_0()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex_none()
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(crate::selectable::label(name)),
                    )
                    .when(show_full_sub, |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(
                                    target.display_path.clone(),
                                )),
                        )
                    }),
            )
            .child(undo_btn)
            .into_any_element()
    }

    fn render_deliverable_row(
        &self,
        index: usize,
        item: &DeliverableItem,
        undo_target: Option<&UndoTargetSummary>,
        is_stale_verified: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let file = &item.entry;
        let name = crate::ports::basename(&file.path);
        let parent = short_parent_path(&file.path);
        let status = self
            .deliverable_statuses
            .get(&crate::ports::canonical_path_key(&file.path))
            .copied();
        let is_missing = status.is_some_and(FileIndexStatus::is_missing);

        let file_kind = crate::file_kind::from_path(&file.path);
        let icon = file_kind.map_or_else(
            || {
                theme::icons::file_text()
                    .size(px(16.))
                    .text_color(self.theme.muted())
                    .into_any_element()
            },
            |kind| {
                flowy_library::file_kind_icon(kind)
                    .size(px(18.))
                    .into_any_element()
            },
        );
        let kind_label = self.t(crate::file_kind::kind_label_key(&file.path));
        let size_label =
            status.and_then(FileIndexStatus::len).map(format_file_size);
        let meta_line = match (size_label, parent.is_empty()) {
            (Some(size), false) => format!("{kind_label} | {size} | {parent}"),
            (Some(size), true) => format!("{kind_label} | {size}"),
            (None, false) => format!("{kind_label} | {parent}"),
            (None, true) => kind_label,
        };

        let badge_elem = if is_missing {
            Some(
                theme::StatusPill::new(self.t("drawer.file_missing_badge"))
                    .debug_selector(format!(
                        "deliverable-badge-missing-{index}"
                    )),
            )
        } else if is_stale_verified {
            Some(
                theme::StatusPill::new(self.t("verify.summary.stale_title"))
                    .danger()
                    .debug_selector(format!("deliverable-badge-stale-{index}")),
            )
        } else {
            item.badge.map(|badge| match badge {
                DeliverableVerifyBadge::Verified => {
                    theme::StatusPill::new(self.t("verify.card.passed"))
                        .success()
                        .debug_selector(format!(
                            "deliverable-badge-verified-{index}"
                        ))
                }
                DeliverableVerifyBadge::Overridden => {
                    theme::StatusPill::new(self.t("verify.override.badge"))
                        .warning()
                        .debug_selector(format!(
                            "deliverable-badge-overridden-{index}"
                        ))
                }
            })
        };

        let path_preview = file.path.clone();
        let undo_task_id_preview =
            undo_target.map(|target| target.task_id.clone());
        let path_reveal = file.path.clone();
        let path_ext = file.path.clone();
        let path_quote = file.path.clone();
        let allow_ext = can_open_deliverable_externally(&path_ext, status);

        let quote_btn = theme::IconButton::new(
            ("deliverable-quote", index as u64),
            format!("{} | {name}", self.t("drawer.quote_file")),
            theme::icons::quote(),
        )
        .variant(theme::ControlVariant::Ghost)
        .size(theme::ControlSize::Small)
        .on_click(cx.listener(move |_drawer, _, _, cx| {
            cx.stop_propagation();
            cx.emit(crate::drawer::DrawerEvent::QuoteFileToComposer {
                path: path_quote.clone(),
            });
        }));

        let reveal_btn = theme::IconButton::new(
            ("deliverable-reveal", index as u64),
            format!("{} | {name}", self.t("board.reveal_folder")),
            theme::icons::folder_open(),
        )
        .variant(theme::ControlVariant::Ghost)
        .size(theme::ControlSize::Small)
        .on_click(cx.listener(move |_drawer, _, _, cx| {
            cx.stop_propagation();
            cx.emit(crate::drawer::DrawerEvent::RevealFile(
                path_reveal.clone(),
            ));
        }))
        .debug_selector(format!("deliverable-reveal-{index}"));

        let ext_btn = allow_ext.then(|| {
            theme::IconButton::new(
                ("deliverable-external", index as u64),
                format!("{} | {name}", self.t("deliverables.open_external")),
                theme::icons::external_link(),
            )
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .on_click(cx.listener(move |_drawer, _, _, cx| {
                cx.stop_propagation();
                cx.emit(crate::drawer::DrawerEvent::OpenFileExternally(
                    path_ext.clone(),
                ));
            }))
            .debug_selector(format!("deliverable-external-{index}"))
        });

        let row_group = SharedString::from(format!("drawer-deliv-row-{index}"));
        let hover_actions = div()
            .absolute()
            .right(px(4.))
            .top_0()
            .bottom_0()
            .pl(px(10.))
            .pr(px(2.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .gap(px(2.))
            .opacity(0.0)
            .group_hover(row_group.clone(), |style| style.opacity(1.0))
            .child(quote_btn)
            .child(reveal_btn)
            .children(ext_btn);

        let row = theme::interactive(
            ("deliverable", index as u64),
            SharedString::from(name.clone()),
            &self.theme,
        )
        .relative()
        .group(row_group)
        .flex_1()
        .min_w_0()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            div()
                .flex_none()
                .size(px(22.))
                .when(is_missing, |el| el.opacity(0.55))
                .flex()
                .items_center()
                .justify_center()
                .child(icon),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_missing {
                                    self.theme.muted()
                                } else {
                                    self.theme.ink()
                                })
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(name.clone()),
                        )
                        .children(badge_elem),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(meta_line),
                ),
        )
        .child(hover_actions)
        .on_click(cx.listener(move |drawer, _, _, cx| {
            let source = drawer.resolve_workspace_file_source(
                &path_preview,
                undo_task_id_preview.as_deref(),
            );
            drawer.open_drawer_file_preview_with_source(
                path_preview.clone(),
                source,
                cx,
            );
        }));

        if let Some(target) = undo_target {
            let undo_btn = self.render_undo_button(
                ("drawer-deliv-undo", index as u64),
                format!("drawer-deliv-undo-{index}"),
                &name,
                target,
                cx,
            );
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(row)
                .child(undo_btn)
                .into_any_element()
        } else {
            row.w_full().into_any_element()
        }
    }

    pub(super) fn artifacts_list_section(
        &self,
        ids: &ArtifactSectionIds,
        section_title: String,
        items: &[LibraryItem],
        matched_undo: &[Option<&UndoTargetSummary>],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(theme::h_divider())
            .child(
                div()
                    .pt(self.theme.space(6.))
                    .pb(px(2.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(section_title)),
            );

        for (index, item) in items.iter().enumerate() {
            let id_preview = item.id.clone();
            let id_save = item.id.clone();
            let icon = crate::library::artifact_file_icon(item).map_or_else(
                || {
                    theme::icons::library()
                        .size(px(16.))
                        .text_color(self.theme.muted())
                        .into_any_element()
                },
                |ico| ico.size(px(18.)).into_any_element(),
            );
            let ext = item.extension.to_ascii_uppercase();
            let meta = match (ext.is_empty(), item.size_bytes) {
                (false, Some(bytes)) => {
                    format!("{ext} | {}", format_file_size(bytes))
                }
                (false, None) => ext,
                (true, Some(bytes)) => format_file_size(bytes),
                (true, None) => item.delivered_date.clone(),
            };
            let unavailable =
                item.availability != ArtifactAvailability::Available;

            let row_group =
                SharedString::from(format!("{}-row-{index}", ids.group));
            let save_overlay = (!unavailable).then(|| {
                let save_btn = theme::IconButton::new(
                    (ids.save, index as u64),
                    format!("{} | {}", self.t("library.save_as"), item.title),
                    theme::icons::download(),
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .on_click(cx.listener(
                    move |_drawer, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(crate::drawer::DrawerEvent::SaveArtifact(
                            id_save.clone(),
                        ));
                    },
                ));
                div()
                    .absolute()
                    .right(px(4.))
                    .top_0()
                    .bottom_0()
                    .pl(px(10.))
                    .pr(px(2.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft())
                    .flex()
                    .items_center()
                    .opacity(0.0)
                    .group_hover(row_group.clone(), |style| style.opacity(1.0))
                    .child(save_btn)
            });

            let row = theme::interactive(
                (ids.row, index as u64),
                SharedString::from(item.title.clone()),
                &self.theme,
            )
            .relative()
            .group(row_group)
            .flex_1()
            .min_w_0()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(self.theme.soft()))
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex_none()
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(item.title.clone()),
                    )
                    .when(!meta.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(meta),
                        )
                    }),
            )
            .children(save_overlay)
            .on_click(cx.listener(move |_drawer, _, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::PreviewArtifact(
                    id_preview.clone(),
                ));
            }));

            let entry_el: AnyElement = if let Some(target) =
                matched_undo.get(index).copied().flatten()
            {
                let undo_btn = self.render_undo_button(
                    (ids.undo, index as u64),
                    format!("{}-undo-{index}", ids.group),
                    &item.title,
                    target,
                    cx,
                );
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(row)
                    .child(undo_btn)
                    .into_any_element()
            } else {
                row.w_full().into_any_element()
            };
            section = section.child(entry_el);
        }

        section.into_any_element()
    }
}
