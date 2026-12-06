//! Workspace deliverables section, hover-floating deliverable rows, and
//! published artifacts section for the Workbench Hub tab.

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

impl WorkbenchDrawer {
    pub(super) fn hub_deliverables_section(
        &self,
        items: &[DeliverableItem],
        latest_count: usize,
        all_count: usize,
        is_snapshot: bool,
        searching: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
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
            section =
                section.child(self.render_deliverable_row(index, item, cx));
        }

        if split_at < items.len() {
            let overflow = &items[split_at..];
            let mut overflow_col = div().w_full().flex().flex_col().gap(px(2.));
            for (offset, item) in overflow.iter().enumerate() {
                overflow_col = overflow_col.child(self.render_deliverable_row(
                    split_at + offset,
                    item,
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

        section.into_any_element()
    }

    fn render_deliverable_row(
        &self,
        index: usize,
        item: &DeliverableItem,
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
            Some(theme::StatusPill::new(self.t("drawer.file_missing_badge")))
        } else {
            item.badge.map(|badge| match badge {
                DeliverableVerifyBadge::Verified => {
                    theme::StatusPill::new(self.t("verify.card.passed"))
                        .success()
                }
                DeliverableVerifyBadge::Overridden => {
                    theme::StatusPill::new(self.t("verify.override.badge"))
                        .warning()
                }
            })
        };

        let path_preview = file.path.clone();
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

        theme::interactive(
            ("deliverable", index as u64),
            SharedString::from(name.clone()),
            &self.theme,
        )
        .relative()
        .group(row_group)
        .w_full()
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
                                .child(name),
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
            drawer.set_preview_file(Some(path_preview.clone()), cx);
        }))
        .into_any_element()
    }

    pub(super) fn published_artifacts_section(
        &self,
        items: &[LibraryItem],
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
                    .child(crate::selectable::label(
                        self.t("drawer.section_published"),
                    )),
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
                SharedString::from(format!("drawer-art-row-{index}"));
            let save_overlay = (!unavailable).then(|| {
                let save_btn = theme::IconButton::new(
                    ("drawer-artifact-save", index as u64),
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

            section = section.child(
                theme::interactive(
                    ("drawer-artifact", index as u64),
                    SharedString::from(item.title.clone()),
                    &self.theme,
                )
                .relative()
                .group(row_group)
                .w_full()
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
                .on_click(cx.listener(
                    move |_drawer, _, _, cx| {
                        cx.emit(crate::drawer::DrawerEvent::PreviewArtifact(
                            id_preview.clone(),
                        ));
                    },
                )),
            );
        }

        section.into_any_element()
    }
}
