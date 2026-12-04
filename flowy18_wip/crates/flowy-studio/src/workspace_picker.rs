//! Floating workspace picker anchored above the Home composer trigger pill.
//!
//! Lets the user pick any local folder directly via the host OS picker, reuse
//! recent folders (MRU), or return to the default isolated workspace without
//! clearing the in-progress prompt draft.

use flowy_ui as theme;
use flowy_ui::drawn_icon::{DrawnIcon, DrawnIconController, StrokeGlyph};
use gpui::{Context, FontWeight, IntoElement, Window, div, prelude::*, px};

use crate::panel::{StudioEvent, StudioPanel};

impl StudioPanel {
    pub(crate) fn workspace_picker_menu(
        &self,
        max_height_px: f32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let pad = self.theme.space(8.0);
        let has_recent = !self.recent_workspaces.is_empty();
        let choose_row = self.workspace_picker_choose_row(window, cx);
        let default_row = self.workspace_picker_default_row(window, cx);
        let recent_section = has_recent
            .then(|| self.workspace_picker_recent_section(window, cx));
        self.popover_card("composer-workspace-picker-panel", 316.0, 8.0, 4.0)
            .p_0()
            .overflow_hidden()
            .child(
                theme::scroll_area(
                    "composer-workspace-picker-scroll",
                    &self.theme,
                )
                .a11y_label(self.t("a11y.scroll_workspace_picker"))
                .debug_selector(|| {
                    "composer-workspace-picker-scroll".to_owned()
                })
                .w_full()
                .max_h_viewport(px(max_height_px))
                .scrollbar_inset(px(6.))
                .viewport_style(move |s| s.p(pad).flex().flex_col().gap(px(4.)))
                .child(choose_row)
                .child(default_row)
                .children(recent_section),
            )
    }

    fn workspace_picker_choose_row(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let label = self.t("composer.choose_folder");
        let policy = self.theme.motion_policy();
        let icon_ctrl = DrawnIconController::use_for(
            "workspace-pick-folder-icon",
            window,
            cx,
        );
        let hover_ctrl = icon_ctrl.clone();
        theme::interactive("workspace-pick-folder", label.clone(), &self.theme)
            .debug_selector(|| "workspace-pick-folder".to_owned())
            .w_full()
            .px(self.theme.space(8.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .bg(self.theme.soft())
            .hover(|style| style.bg(self.theme.dock_hover()))
            .on_hover(move |hovered, _, cx| {
                hover_ctrl.set_hovered(*hovered, cx);
            })
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                DrawnIcon::new(
                    "workspace-pick-folder-icon",
                    StrokeGlyph::FolderOpen,
                )
                .size(px(14.))
                .color(self.theme.status_active())
                .policy(policy)
                .controller(icon_ctrl),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                cx.emit(StudioEvent::PickDraftWorkspace);
                cx.notify();
            }))
    }

    fn workspace_picker_default_row(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let title = self.t("composer.workspace_default");
        let subtitle = self.t("composer.workspace_default_sub");
        let selected = self.draft_workspace.is_none();
        let a11y_label = format!("{title} \u{00b7} {subtitle}");
        let policy = self.theme.motion_policy();
        let icon_ctrl = DrawnIconController::use_for(
            "workspace-opt-default-icon",
            window,
            cx,
        );
        let hover_ctrl = icon_ctrl.clone();
        theme::interactive("workspace-opt-default", a11y_label, &self.theme)
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(self.theme.soft()))
            .on_hover(move |hovered, _, cx| {
                hover_ctrl.set_hovered(*hovered, cx);
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        DrawnIcon::new(
                            "workspace-opt-default-icon",
                            StrokeGlyph::FolderOpen,
                        )
                        .size(px(13.))
                        .color(self.theme.muted())
                        .policy(policy)
                        .controller(icon_ctrl),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(title)),
                            )
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.caption_size())
                                    .text_color(self.theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(subtitle)),
                            ),
                    ),
            )
            .when(selected, |row| {
                row.child(
                    DrawnIcon::new(
                        "workspace-opt-default-check",
                        StrokeGlyph::Check,
                    )
                    .size(px(13.))
                    .color(self.theme.status_active())
                    .policy(policy),
                )
            })
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                panel.bind_default_workspace(cx);
            }))
    }

    fn workspace_picker_recent_section(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let mut section = div()
            .mt(px(4.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .px(self.theme.space(8.))
                    .pt(px(8.))
                    .pb(px(2.))
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("composer.recent_workspaces"),
                    )),
            );

        for (idx, item) in self.recent_workspaces.iter().enumerate() {
            let root = item.root.clone();
            let pin_root = item.root.clone();
            let remove_root = item.root.clone();
            let pinned = item.pinned;
            let unavailable = self.is_recent_workspace_unavailable(&root);
            let selected = self.draft_workspace.as_deref().is_some_and(|cur| {
                crate::workspaces::paths_equal_lexical(cur, &root)
            });
            let name = crate::workspaces::folder_basename(&root);
            let path_label = crate::ports::display_path(&root);
            let subtitle = if unavailable {
                format!(
                    "{} \u{00b7} {path_label}",
                    self.t("composer.workspace_unavailable")
                )
            } else {
                path_label.clone()
            };
            let a11y_label = format!("{name} \u{00b7} {subtitle}");
            let pin_label = format!(
                "{} \u{00b7} {name} \u{00b7} {path_label}",
                self.t(if pinned {
                    "composer.unpin_workspace"
                } else {
                    "composer.pin_workspace"
                })
            );
            let remove_label = format!(
                "{} \u{00b7} {name} \u{00b7} {path_label}",
                self.t("composer.remove_recent_workspace")
            );
            let policy = self.theme.motion_policy();
            let icon_id = ("workspace-opt-recent-icon", idx as u64);
            let icon_ctrl = DrawnIconController::use_for(icon_id, window, cx);
            let hover_ctrl = icon_ctrl.clone();
            let leading_icon = if unavailable {
                theme::icons::circle_alert()
                    .size(px(13.))
                    .flex_none()
                    .text_color(self.theme.status_attention())
                    .into_any_element()
            } else {
                DrawnIcon::new(icon_id, StrokeGlyph::FolderOpen)
                    .size(px(13.))
                    .color(if selected {
                        self.theme.status_active()
                    } else {
                        self.theme.muted()
                    })
                    .policy(policy)
                    .controller(icon_ctrl)
                    .into_any_element()
            };
            section = section.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        theme::interactive(
                            ("workspace-opt-recent", idx as u64),
                            a11y_label,
                            &self.theme,
                        )
                        .min_w_0()
                        .flex_1()
                        .px(self.theme.space(8.))
                        .py(px(6.))
                        .rounded(self.theme.radius_control())
                        .cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                        .on_hover(move |hovered, _, cx| {
                            hover_ctrl.set_hovered(*hovered, cx);
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(leading_icon)
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .font(theme::ui_font())
                                                .text_size(
                                                    self.theme.helper_size(),
                                                )
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(self.theme.ink())
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .truncate()
                                                .child(
                                                    crate::selectable::label(
                                                        name,
                                                    ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font(theme::ui_font())
                                                .text_size(
                                                    self.theme.caption_size(),
                                                )
                                                .text_color(if unavailable {
                                                    self.theme
                                                        .status_attention()
                                                } else {
                                                    self.theme.muted()
                                                })
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .truncate()
                                                .child(
                                                    crate::selectable::label(
                                                        subtitle,
                                                    ),
                                                ),
                                        ),
                                ),
                        )
                        .when(selected, |row| {
                            row.child(
                                DrawnIcon::new(
                                    ("workspace-opt-recent-check", idx as u64),
                                    StrokeGlyph::Check,
                                )
                                .size(px(13.))
                                .color(self.theme.status_active())
                                .policy(policy),
                            )
                        })
                        .on_click(cx.listener(
                            move |panel, _, _, cx| {
                                panel.close_all_popovers();
                                let _ = panel.bind_draft_workspace(&root, cx);
                            },
                        )),
                    )
                    .child(
                        theme::interactive(
                            ("workspace-pin-recent", idx as u64),
                            pin_label,
                            &self.theme,
                        )
                        .size(px(22.))
                        .flex_none()
                        .rounded(self.theme.radius_control())
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if pinned {
                            self.theme.status_active()
                        } else {
                            self.theme.muted()
                        })
                        .hover(|style| {
                            style.bg(self.theme.soft()).text_color(if pinned {
                                self.theme.status_active()
                            } else {
                                self.theme.ink()
                            })
                        })
                        .child(theme::icons::pin().size(px(11.)))
                        .on_click(cx.listener(
                            move |panel, _, _, cx| {
                                cx.stop_propagation();
                                panel.toggle_recent_workspace_pinned(
                                    &pin_root, cx,
                                );
                            },
                        )),
                    )
                    .child(
                        theme::interactive(
                            ("workspace-remove-recent", idx as u64),
                            remove_label,
                            &self.theme,
                        )
                        .size(px(22.))
                        .flex_none()
                        .rounded(self.theme.radius_control())
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(self.theme.muted())
                        .hover(|style| {
                            style
                                .bg(self.theme.soft())
                                .text_color(self.theme.ink())
                        })
                        .child(theme::icons::x().size(px(11.)))
                        .on_click(cx.listener(
                            move |panel, _, _, cx| {
                                cx.stop_propagation();
                                panel.remove_recent_workspace(&remove_root, cx);
                            },
                        )),
                    ),
            );
        }
        section
    }
}
