//! Floating workspace picker anchored above the Home composer trigger pill.
//!
//! Lets the user pick any local folder directly via the host OS picker, reuse
//! recent folders (MRU), or return to the default isolated workspace without
//! clearing the in-progress prompt draft.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{App, FontWeight, IntoElement, Window, div, prelude::*, px};

/// Action emitted when the user activates any control inside
/// [`WorkspacePickerPopover`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspacePickerAction {
    PickFolder,
    SelectDefault,
    SelectRecent(PathBuf),
    TogglePinRecent(PathBuf),
    RemoveRecent(PathBuf),
}

/// Callback invoked when the user selects, pins, or removes a workspace entry.
pub type WorkspacePickerActionHandler =
    Arc<dyn Fn(WorkspacePickerAction, &mut Window, &mut App) + 'static>;

/// Pure declarative floating workspace picker menu.
#[derive(IntoElement)]
pub struct WorkspacePickerPopover {
    pub recent_workspaces: Vec<crate::workspaces::RecentWorkspace>,
    pub recent_workspace_unavailable: HashSet<String>,
    pub draft_workspace: Option<PathBuf>,
    pub max_height_px: f32,
    pub i18n: flowy_i18n::I18n,
    pub on_action: WorkspacePickerActionHandler,
}

impl WorkspacePickerPopover {
    fn is_recent_unavailable(&self, root: &Path) -> bool {
        let key = crate::workspaces::lexical_path_key(root);
        self.recent_workspace_unavailable.contains(&key)
    }

    fn choose_row(
        &self,
        theme: theme::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let label = self.i18n.t("composer.choose_folder");
        let on_action = Arc::clone(&self.on_action);
        theme::interactive("workspace-pick-folder", label.clone(), &theme)
            .debug_selector(|| "workspace-pick-folder".to_owned())
            .w_full()
            .px(theme.space(8.))
            .py(px(7.))
            .rounded(theme.radius_control())
            .cursor_pointer()
            .bg(theme.soft())
            .hover(move |style| style.bg(theme.dock_hover()))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                theme::icons::folder_open()
                    .size(px(14.))
                    .flex_none()
                    .text_color(theme.status_active()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .font(theme::ui_font())
                    .text_size(theme.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .on_click(move |_, window, cx| {
                on_action(WorkspacePickerAction::PickFolder, window, cx);
            })
    }

    fn default_row(
        &self,
        theme: theme::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let title = self.i18n.t("composer.workspace_default");
        let subtitle = self.i18n.t("composer.workspace_default_sub");
        let selected = self.draft_workspace.is_none();
        let a11y_label = format!("{title} \u{00b7} {subtitle}");
        let on_action = Arc::clone(&self.on_action);
        theme::interactive("workspace-opt-default", a11y_label, &theme)
            .w_full()
            .px(theme.space(8.))
            .py(px(6.))
            .rounded(theme.radius_control())
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover_bg()))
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
                        theme::icons::folder_open()
                            .size(px(13.))
                            .flex_none()
                            .text_color(theme.muted()),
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
                                    .text_size(theme.helper_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(title)),
                            )
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(subtitle)),
                            ),
                    ),
            )
            .when(selected, |row| {
                row.child(
                    theme::icons::check()
                        .size(px(13.))
                        .flex_none()
                        .text_color(theme.status_active()),
                )
            })
            .on_click(move |_, window, cx| {
                on_action(WorkspacePickerAction::SelectDefault, window, cx);
            })
    }

    fn recent_section(
        &self,
        theme: theme::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let mut section = div()
            .mt(px(4.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(theme::h_divider())
            .child(
                div()
                    .px(theme.space(8.))
                    .pt(px(8.))
                    .pb(px(2.))
                    .font(theme::ui_font())
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .child(crate::selectable::label(
                        self.i18n.t("composer.recent_workspaces"),
                    )),
            );

        for (idx, item) in self.recent_workspaces.iter().enumerate() {
            let root = item.root.clone();
            let pin_root = item.root.clone();
            let remove_root = item.root.clone();
            let pinned = item.pinned;
            let unavailable = self.is_recent_unavailable(&root);
            let selected = self.draft_workspace.as_deref().is_some_and(|cur| {
                crate::workspaces::paths_equal_lexical(cur, &root)
            });
            let name = crate::workspaces::folder_basename(&root);
            let path_label = crate::ports::display_path(&root);
            let subtitle = if unavailable {
                format!(
                    "{} \u{00b7} {path_label}",
                    self.i18n.t("composer.workspace_unavailable")
                )
            } else {
                path_label.clone()
            };
            let a11y_label = format!("{name} \u{00b7} {subtitle}");
            let pin_label = format!(
                "{} \u{00b7} {name} \u{00b7} {path_label}",
                self.i18n.t(if pinned {
                    "composer.unpin_workspace"
                } else {
                    "composer.pin_workspace"
                })
            );
            let remove_label = format!(
                "{} \u{00b7} {name} \u{00b7} {path_label}",
                self.i18n.t("composer.remove_recent_workspace")
            );
            let leading_icon = if unavailable {
                theme::icons::circle_alert()
                    .size(px(13.))
                    .flex_none()
                    .text_color(theme.status_attention())
            } else {
                theme::icons::folder_open()
                    .size(px(13.))
                    .flex_none()
                    .text_color(if selected {
                        theme.status_active()
                    } else {
                        theme.muted()
                    })
            };
            let on_select = Arc::clone(&self.on_action);
            let on_pin = Arc::clone(&self.on_action);
            let on_remove = Arc::clone(&self.on_action);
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
                            &theme,
                        )
                        .min_w_0()
                        .flex_1()
                        .px(theme.space(8.))
                        .py(px(6.))
                        .rounded(theme.radius_control())
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.hover_bg()))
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
                                                .text_size(theme.helper_size())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.ink())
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
                                                .text_size(theme.caption_size())
                                                .text_color(if unavailable {
                                                    theme.status_attention()
                                                } else {
                                                    theme.muted()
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
                                theme::icons::check()
                                    .size(px(13.))
                                    .flex_none()
                                    .text_color(theme.status_active()),
                            )
                        })
                        .on_click(
                            move |_, window, cx| {
                                on_select(
                                    WorkspacePickerAction::SelectRecent(
                                        root.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            },
                        ),
                    )
                    .child(
                        theme::interactive(
                            ("workspace-pin-recent", idx as u64),
                            pin_label,
                            &theme,
                        )
                        .size(px(22.))
                        .flex_none()
                        .rounded(theme.radius_control())
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if pinned {
                            theme.status_active()
                        } else {
                            theme.muted()
                        })
                        .hover(move |style| {
                            style.bg(theme.hover_bg()).text_color(if pinned {
                                theme.status_active()
                            } else {
                                theme.ink()
                            })
                        })
                        .child(theme::icons::pin().size(px(11.)))
                        .on_click(
                            move |_, window, cx| {
                                cx.stop_propagation();
                                on_pin(
                                    WorkspacePickerAction::TogglePinRecent(
                                        pin_root.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            },
                        ),
                    )
                    .child(
                        theme::interactive(
                            ("workspace-remove-recent", idx as u64),
                            remove_label,
                            &theme,
                        )
                        .size(px(22.))
                        .flex_none()
                        .rounded(theme.radius_control())
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted())
                        .hover(move |style| {
                            style.bg(theme.hover_bg()).text_color(theme.ink())
                        })
                        .child(theme::icons::x().size(px(11.)))
                        .on_click(
                            move |_, window, cx| {
                                cx.stop_propagation();
                                on_remove(
                                    WorkspacePickerAction::RemoveRecent(
                                        remove_root.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            },
                        ),
                    ),
            );
        }
        section
    }
}

impl RenderOnce for WorkspacePickerPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let pad = theme.space(8.0);
        let has_recent = !self.recent_workspaces.is_empty();
        let choose_row = self.choose_row(theme);
        let default_row = self.default_row(theme);
        let recent_section = has_recent.then(|| self.recent_section(theme));
        crate::menus::popover_card(
            "composer-workspace-picker-panel",
            316.0,
            8.0,
            4.0,
            theme,
        )
        .p_0()
        .overflow_hidden()
        .child(
            theme::scroll_area("composer-workspace-picker-scroll", &theme)
                .a11y_label(self.i18n.t("a11y.scroll_workspace_picker"))
                .debug_selector(|| {
                    "composer-workspace-picker-scroll".to_owned()
                })
                .w_full()
                .max_h_viewport(px(self.max_height_px))
                .scrollbar_inset(px(6.))
                .viewport_style(move |s| s.p(pad).flex().flex_col().gap(px(4.)))
                .child(choose_row)
                .child(default_row)
                .children(recent_section),
        )
    }
}
