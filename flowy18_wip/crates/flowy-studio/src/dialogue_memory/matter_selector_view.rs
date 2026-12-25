//! Stateless native GPUI renderers for the Chat header matter selector
//! trigger, matter selector popover, and matter-switch confirmation modal.

use flowy_i18n::I18n;
use flowy_memory::MemorySubject;
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, ClickEvent, Entity, FocusHandle, FontWeight, div,
    prelude::*, px,
};

use super::controller::DialogueMemoryController;
use super::state::{LoadPhase, MATTER_SELECTOR_ANCHOR_ID};

const SELECTOR_WIDTH_PX: f32 = 280.0;

pub(super) fn render_matter_selector_trigger(
    controller: &Entity<DialogueMemoryController>,
    open: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
    on_toggle: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let (label, is_bound) = if let Some(subject) = ctrl.verified_matter() {
        let name = disambiguated_matter_name(subject, ctrl.active_matters());
        (
            i18n.tf("memory.matter_bound_label", &[("name", name.as_str())]),
            true,
        )
    } else if ctrl.is_verifying_matter() {
        (i18n.t("memory.matter_loading_label"), false)
    } else {
        (i18n.t("memory.matter_unbound_label"), false)
    };
    let chevron = if open {
        ui::icons::chevron_up().size(px(11.))
    } else {
        ui::icons::chevron_down().size(px(11.))
    };
    let (bg, fg, border) = if open {
        (
            theme.selected_bg(),
            theme.selected_ink(),
            theme.control_border_hover(),
        )
    } else if is_bound {
        (
            theme.selected_bg(),
            theme.selected_ink(),
            theme.selected_ink().opacity(0.28),
        )
    } else {
        (
            theme.soft().opacity(0.7),
            theme.muted(),
            theme.control_border(),
        )
    };
    let hover_bg = if open || is_bound {
        theme.selected_bg()
    } else {
        theme.dock_hover()
    };
    let trigger =
        ui::interactive("chat-matter-selector", label.clone(), &theme)
            .occlude()
            .debug_selector(|| MATTER_SELECTOR_ANCHOR_ID.to_owned())
            .flex_shrink(1.0)
            .min_w_0()
            .max_w(px(220.))
            .h(px(24.))
            .px(theme.space(8.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(border)
            .bg(bg)
            .font(ui::ui_font())
            .text_size(theme.caption_size())
            .font_weight(if is_bound {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(fg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).text_color(theme.ink()))
            .flex()
            .items_center()
            .gap(px(5.))
            .child(ui::icons::folder().size(px(11.)).flex_none().text_color(fg))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .child(chevron.flex_none().text_color(fg))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_toggle(window, cx);
            });
    ui::anchor_trigger(trigger, MATTER_SELECTOR_ANCHOR_ID, ui_ctx)
        .min_w_0()
        .flex_shrink(1.0)
        .into_any_element()
}

pub(super) fn render_matter_selector_popover(
    controller: &Entity<DialogueMemoryController>,
    selected_preview_count: usize,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let current_matter_id = ctrl.raw_matter_id().map(str::to_owned);
    let busy = ctrl.is_binding_busy();
    let open_failed = ctrl.is_open_failed();
    let bind_error = ctrl.bind_error();
    let phase = ctrl.matters_phase();
    let matters: Vec<MemorySubject> = ctrl.active_matters().to_vec();

    let mut panel = div()
        .id("chat-matter-selector-panel")
        .debug_selector(|| "chat-matter-selector-panel".to_owned())
        .w(px(SELECTOR_WIDTH_PX))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.control_border())
        .bg(theme.card())
        .p(px(6.))
        .flex()
        .flex_col()
        .gap(px(4.));

    if let Some(err_key) = bind_error {
        panel = panel.child(
            ui::Notice::new("matter-selector-error", i18n.t(err_key))
                .error()
                .bordered()
                .aria_label(i18n.t(err_key)),
        );
    }

    if open_failed {
        panel = panel.child(
            ui::Notice::new(
                "matter-selector-unavailable",
                i18n.t("memory.service_unavailable"),
            )
            .error()
            .bordered()
            .aria_label(i18n.t("memory.service_unavailable")),
        );
    }

    let global_selected = current_matter_id.is_none();
    let target_global = controller.clone();
    panel = panel.child(selector_row(
        "matter-option-global",
        i18n.t("memory.matter_option_global"),
        global_selected,
        busy,
        theme,
        move |_, _, cx| {
            target_global.update(cx, |c, cx| {
                c.request_select_matter(None, selected_preview_count, cx);
            });
        },
    ));

    panel = panel.child(
        div()
            .w_full()
            .h(px(1.))
            .my(px(2.))
            .bg(theme.control_border().opacity(0.6)),
    );

    match phase {
        LoadPhase::Loading if matters.is_empty() => {
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(10.))
                    .font(ui::ui_font())
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .child(i18n.t("memory.loading")),
            );
        }
        LoadPhase::Error(key) => {
            panel = panel.child(
                ui::Notice::new("matter-selector-load-err", i18n.t(key))
                    .error()
                    .bordered()
                    .aria_label(i18n.t(key)),
            );
        }
        _ if matters.is_empty() => {
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(8.))
                    .font(ui::ui_font())
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .child(i18n.t("memory.matter_list_empty")),
            );
        }
        _ => {
            let mut list = ui::scroll_area("matter-selector-scroll", &theme)
                .a11y_label(i18n.t("a11y.scroll_matter_selector"))
                .max_h_viewport(px(200.))
                .contain_scroll()
                .viewport_style(|vp| vp.flex().flex_col().gap(px(2.)));
            for matter in &matters {
                let is_selected =
                    current_matter_id.as_deref() == Some(matter.id.as_str());
                let target = controller.clone();
                let mid = matter.id.clone();
                let label = disambiguated_matter_name(matter, &matters);
                list = list.child(selector_row(
                    gpui::SharedString::from(format!(
                        "matter-opt-{}",
                        matter.id
                    )),
                    label,
                    is_selected,
                    busy,
                    theme,
                    move |_, _, cx| {
                        target.update(cx, |c, cx| {
                            c.request_select_matter(
                                Some(mid.clone()),
                                selected_preview_count,
                                cx,
                            );
                        });
                    },
                ));
            }
            panel = panel.child(list);
        }
    }

    panel = panel
        .child(
            div()
                .w_full()
                .h(px(1.))
                .my(px(2.))
                .bg(theme.control_border().opacity(0.6)),
        )
        .child(
            div()
                .px(px(8.))
                .py(px(4.))
                .font(ui::ui_font())
                .text_size(theme.caption_size())
                .line_height(theme.multiline_line_height())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(i18n.t("memory.matter_scope_hint")),
        )
        .child({
            let target = controller.clone();
            action_row(
                "matter-selector-new-chat",
                ui::icons::plus().size(px(13.)),
                i18n.t("memory.new_chat_isolate"),
                theme,
                move |_, _, cx| {
                    target
                        .update(cx, DialogueMemoryController::request_new_chat);
                },
            )
        })
        .child({
            let target = controller.clone();
            action_row(
                "matter-selector-manage",
                ui::icons::chevron_right().size(px(13.)),
                i18n.t("memory.manage_entry"),
                theme,
                move |_, _, cx| {
                    target.update(
                        cx,
                        DialogueMemoryController::request_open_management,
                    );
                },
            )
        });

    panel.into_any_element()
}

pub(super) fn render_switch_confirm_modal(
    controller: &Entity<DialogueMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> Option<AnyElement> {
    let ctrl = controller.read(cx);
    let confirm = ctrl.switch_confirm()?;
    let busy = ctrl.is_binding_busy();
    let bind_error = ctrl.bind_error();
    let cancel_focus = ctrl.switch_cancel_focus().clone();

    let title = i18n.t("memory.switch_confirm_title");
    let count_str = confirm.selected_count.to_string();
    let target_label = confirm
        .target_name
        .clone()
        .unwrap_or_else(|| i18n.t("memory.matter_option_global"));
    let body_text = i18n.tf(
        "memory.switch_confirm_body",
        &[
            ("count", count_str.as_str()),
            ("target", target_label.as_str()),
        ],
    );

    let mut body = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .font(ui::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.multiline_line_height())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(body_text),
        );
    if let Some(err_key) = bind_error {
        body = body.child(
            ui::Notice::new("matter-switch-confirm-error", i18n.t(err_key))
                .error()
                .bordered()
                .aria_label(i18n.t(err_key)),
        );
    }

    let cancel_target = controller.clone();
    let new_chat_target = controller.clone();
    let confirm_target = controller.clone();
    // Omit header close button so Cancel is the very first tab-stop inside the
    // modal and receives deterministic safe default focus via OverlayHost.
    let shell =
        ui::ModalShell::new("matter-switch-confirm-dialog", title.clone())
            .layer_id("matter-switch-confirm-layer")
            .size(ui::ModalSize::Compact)
            .scrollable(false)
            .title(title)
            .body(body)
            .footer_leading(focusable_secondary_button(
                "cancel-matter-switch",
                i18n.t("more.cancel"),
                &cancel_focus,
                busy,
                theme,
                move |_, _, cx| {
                    cx.stop_propagation();
                    cancel_target.update(cx, |c, cx| {
                        let _ = c.cancel_switch_confirm(cx);
                    });
                },
            ))
            .footer(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::Button::new(
                            "matter-switch-new-chat",
                            i18n.t("memory.new_chat_isolate"),
                        )
                        .variant(ui::ControlVariant::Secondary)
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            new_chat_target.update(
                                cx,
                                DialogueMemoryController::request_new_chat,
                            );
                        }),
                    )
                    .child(
                        ui::Button::new(
                            "confirm-matter-switch",
                            i18n.t("memory.switch_confirm_action"),
                        )
                        .variant(ui::ControlVariant::Primary)
                        .loading(busy)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            confirm_target.update(
                                cx,
                                DialogueMemoryController::confirm_switch_matter,
                            );
                        }),
                    ),
            )
            .debug_selector("matter-switch-confirm-bounds");

    Some(shell.render(&theme, ui_ctx, cx))
}

fn selector_row(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    disabled: bool,
    theme: ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> ui::InteractiveDiv {
    ui::button(id, label.clone(), disabled, &theme, on_click)
        .w_full()
        .min_w_0()
        .h(px(30.))
        .px(px(8.))
        .rounded(theme.radius_control())
        .bg(if selected {
            theme.selected_bg()
        } else {
            theme.card()
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .font(ui::ui_font())
        .text_size(theme.helper_size())
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected {
            theme.selected_ink()
        } else {
            theme.ink()
        })
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled && !selected, move |el| {
            el.hover(move |s| s.bg(theme.hover_bg()))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(label),
        )
        .when(selected, |el| {
            el.child(
                ui::icons::check()
                    .size(px(13.))
                    .flex_none()
                    .text_color(theme.status_active()),
            )
        })
}

fn action_row(
    id: &'static str,
    icon: ui::icons::Icon,
    label: String,
    theme: ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> ui::InteractiveDiv {
    ui::interactive(id, label.clone(), &theme)
        .w_full()
        .min_w_0()
        .h(px(28.))
        .px(px(8.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .gap(px(6.))
        .font(ui::ui_font())
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .cursor_pointer()
        .hover(move |s| s.bg(theme.hover_bg()).text_color(theme.ink()))
        .child(icon.flex_none())
        .child(label)
        .on_click(on_click)
}

pub(super) fn focusable_secondary_button(
    id: &'static str,
    label: String,
    focus: &FocusHandle,
    disabled: bool,
    theme: ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> ui::InteractiveDiv {
    let colors = theme.control_colors(ui::ControlVariant::Secondary);
    let hover = colors.hover;
    let hover_border = colors.hover_border;
    ui::button(id, label.clone(), disabled, &theme, on_click)
        .track_focus(focus)
        .tab_stop(!disabled)
        .h(theme.control_height(ui::ControlSize::Medium))
        .min_w(px(72.))
        .px(theme.control_padding(ui::ControlSize::Medium))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(colors.border)
        .bg(colors.background)
        .text_color(colors.foreground)
        .text_size(theme.control_text_size(ui::ControlSize::Medium))
        .line_height(theme.control_line_height_for(ui::ControlSize::Medium))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, move |el| {
            el.hover(move |s| s.bg(hover).border_color(hover_border))
        })
        .child(label)
}

/// Appends the trailing 8-char stable id suffix only when another matter in
/// `all` shares the same display name (`NAV-01`).
#[must_use]
pub(super) fn disambiguated_matter_name(
    subject: &MemorySubject,
    all: &[MemorySubject],
) -> String {
    let duplicated = all
        .iter()
        .any(|other| other.id != subject.id && other.name == subject.name);
    if duplicated {
        format!("{} · {}", subject.name, crate::ports::short_id(&subject.id))
    } else {
        subject.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use flowy_memory::{MemorySubject, SubjectKind};

    use super::disambiguated_matter_name;

    fn sample_matter(id: &str, name: &str) -> MemorySubject {
        MemorySubject {
            id: id.to_owned(),
            kind: SubjectKind::Matter,
            name: name.to_owned(),
            contact_org: None,
            archived: false,
            row_rev: 1,
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn disambiguates_only_colliding_matter_names() {
        let a = sample_matter("mat-a-00000001", "青禾项目");
        let b = sample_matter("mat-b-00000002", "青禾项目");
        let unique = sample_matter("mat-u-00000003", "独一事项");
        let all = [a.clone(), b.clone(), unique.clone()];
        assert_eq!(disambiguated_matter_name(&a, &all), "青禾项目 · 00000001");
        assert_eq!(disambiguated_matter_name(&b, &all), "青禾项目 · 00000002");
        assert_eq!(disambiguated_matter_name(&unique, &all), "独一事项");
        assert_eq!(
            disambiguated_matter_name(&a, std::slice::from_ref(&a)),
            "青禾项目"
        );
    }
}
