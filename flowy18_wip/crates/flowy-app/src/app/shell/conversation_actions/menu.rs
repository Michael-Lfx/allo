//! Stateless session context menu popover, menu open/toggle helpers, and
//! 5-second archive-undo toast banner for [`ConversationActionController`].

use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, FontWeight, Pixels,
    Point, Role, Stateful, TextRun, Window, div, prelude::*, px,
};

use super::{
    ConversationActionController, ConversationActionEvent, SessionMenuState,
};
use crate::i18n::I18n;

/// Inputs required to render the unified session context menu popover.
pub(in crate::app) struct SessionMenuProps<'a> {
    pub(in crate::app) controller: &'a Entity<ConversationActionController>,
    pub(in crate::app) session_id: &'a str,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) ui: &'a UiContext,
}

impl ConversationActionController {
    pub(in crate::app) fn toggle_session_menu(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.toggle_session_menu_anchored(
            session_id,
            format!("task-menu-trigger-{session_id}"),
            cx,
        )
    }

    pub(in crate::app) fn toggle_session_menu_anchored(
        &mut self,
        session_id: &str,
        anchor_id: String,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.update_session_menu(session_id, anchor_id, None, true, cx)
    }

    /// Opens the unified session menu anchored at a window coordinate (used by
    /// right-click on sidebar rows and Progress Board rows).
    pub(in crate::app) fn open_session_menu_at(
        &mut self,
        session_id: &str,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        let anchor_id = format!("task-menu-point-{session_id}");
        self.update_session_menu(
            session_id,
            anchor_id,
            Some(position),
            false,
            cx,
        )
    }

    fn update_session_menu(
        &mut self,
        session_id: &str,
        anchor_id: String,
        point_position: Option<Point<Pixels>>,
        toggle_same: bool,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.with_sync_events(|ctrl| {
            if ctrl.delete_state.busy {
                return;
            }
            let id = session_id.to_owned();
            let point_anchor =
                point_position.map(|pos| (anchor_id.clone(), pos));
            ctrl.emit_or_collect(
                ConversationActionEvent::PrepareSessionMenu { point_anchor },
                cx,
            );
            let same = toggle_same
                && ctrl.session_menu.as_ref().is_some_and(|menu| {
                    menu.session_id == id && menu.anchor_id == anchor_id
                });
            ctrl.session_menu = (!same).then_some(SessionMenuState {
                session_id: id,
                anchor_id,
            });
            cx.notify();
        })
    }

    fn session_flags(&self, session_id: &str) -> (bool, bool) {
        let session = self
            .agent
            .list_sessions()
            .into_iter()
            .find(|s| s.id == session_id);
        let pinned = session.as_ref().is_some_and(|s| s.pinned);
        let archived = session.as_ref().is_some_and(|s| s.archived);
        (pinned, archived)
    }

    fn archive_undo_banner_data(&self) -> Option<(&str, usize)> {
        self.archive_undo
            .active
            .as_ref()
            .map(|entry| (entry.title.as_str(), entry.paused_automations))
    }

    fn request_toggle_archived(
        &mut self,
        session_id: String,
        archived: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.session_menu = None;
        cx.emit(ConversationActionEvent::ArchiveToggleRequested {
            session_id,
            archived,
        });
        cx.notify();
    }

    fn copy_session_id(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.session_menu = None;
        cx.write_to_clipboard(ClipboardItem::new_string(session_id.to_owned()));
        self.emit_or_collect(
            ConversationActionEvent::StudioNotice("chat.id_copied"),
            cx,
        );
        cx.notify();
    }
}

/// Width of a context menu so every label fits on one line.
fn context_menu_width(
    window: &Window,
    labels: &[&str],
    font_size: Pixels,
    locale_code: &str,
) -> Pixels {
    let font = ui::ui_font_for_locale(locale_code);
    let text = labels
        .iter()
        .map(|label| {
            let run = TextRun {
                len: label.len(),
                font: font.clone(),
                ..Default::default()
            };
            window
                .text_system()
                .layout_line(*label, font_size, &[run], None)
                .width
        })
        .max()
        .unwrap_or(px(0.));
    let rem = window.rem_size();
    text + px(30.) + rem * 2.
}

pub(in crate::app) fn render_session_menu(
    props: SessionMenuProps<'_>,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let (pinned, archived) =
        props.controller.read(cx).session_flags(props.session_id);

    let pin_id = props.session_id.to_owned();
    let rename_id = props.session_id.to_owned();
    let archive_id = props.session_id.to_owned();
    let delete_id = props.session_id.to_owned();
    let copy_id = props.session_id.to_owned();

    let pin_label =
        props.i18n.t(if pinned { "chat.unpin" } else { "chat.pin" });
    let rename_label = props.i18n.t("chat.rename");
    let archive_label = props.i18n.t(if archived {
        "chat.unarchive"
    } else {
        "chat.archive"
    });
    let copy_id_label = props.i18n.t("chat.copy_id");
    let delete_label = props.i18n.t("chat.delete");
    let width = context_menu_width(
        window,
        &[
            pin_label.as_str(),
            rename_label.as_str(),
            archive_label.as_str(),
            copy_id_label.as_str(),
            delete_label.as_str(),
        ],
        props.theme.body_size(),
        props.i18n.locale().code(),
    );

    let pin_target = props.controller.clone();
    let rename_target = props.controller.clone();
    let archive_target = props.controller.clone();
    let copy_target = props.controller.clone();
    let delete_target = props.controller.clone();

    ui::menu(
        "conversation-menu",
        props.i18n.t("library.more"),
        &props.theme,
        props.ui,
        cx,
    )
    .w(width)
    .on_click(|_event, _window, cx| cx.stop_propagation())
    .child(context_menu_row(
        "pin-conversation",
        ui::icons::pin(),
        pin_label,
        false,
        props.theme,
        move |cx| {
            pin_target.update(cx, |ctrl, cx| {
                ctrl.toggle_session_pinned_inner(&pin_id, !pinned, cx);
            });
        },
    ))
    .child(context_menu_row(
        "rename-conversation",
        ui::icons::square_pen(),
        rename_label,
        false,
        props.theme,
        move |cx| {
            rename_target.update(cx, |ctrl, cx| {
                ctrl.request_open_rename(&rename_id, cx);
            });
        },
    ))
    .child(context_menu_row(
        "archive-conversation",
        ui::icons::archive(),
        archive_label,
        false,
        props.theme,
        move |cx| {
            archive_target.update(cx, |ctrl, cx| {
                ctrl.request_toggle_archived(archive_id.clone(), !archived, cx);
            });
        },
    ))
    .child(context_menu_row(
        "copy-conversation-id",
        ui::icons::copy(),
        copy_id_label,
        false,
        props.theme,
        move |cx| {
            copy_target.update(cx, |ctrl, cx| {
                ctrl.copy_session_id(&copy_id, cx);
            });
        },
    ))
    .child(div().my(px(2.)).w_full().child(ui::h_divider()))
    .child(context_menu_row(
        "delete-conversation",
        ui::icons::trash(),
        delete_label,
        true,
        props.theme,
        move |cx| {
            delete_target.update(cx, |ctrl, cx| {
                ctrl.request_open_delete(delete_id.clone(), cx);
            });
        },
    ))
}

fn context_menu_row(
    id: &'static str,
    icon: ui::icons::Icon,
    label: String,
    danger: bool,
    theme: ResolvedTheme,
    action: impl Fn(&mut App) + 'static,
) -> ui::InteractiveDiv {
    let hover_bg = theme.soft();
    let fg = if danger { theme.danger() } else { theme.ink() };
    ui::interactive(id, label.clone(), &theme)
        .w_full()
        .h(theme.control_height(ui::ControlSize::Medium))
        .rounded(theme.radius_control())
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .hover(move |row| row.bg(hover_bg))
        .child(icon.size(px(14.)))
        .text_color(fg)
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(fg)
                .child(label),
        )
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            action(cx);
        })
}

pub(in crate::app) fn render_archive_undo_banner(
    controller: &Entity<ConversationActionController>,
    activity_visible: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> Option<AnyElement> {
    let ctrl = controller.read(cx);
    let (title, paused_automations) = ctrl.archive_undo_banner_data()?;
    let message = if paused_automations > 0 {
        let count = paused_automations.to_string();
        i18n.tf(
            "chat.archive_undo_with_automations",
            &[("count", count.as_str())],
        )
    } else {
        i18n.tf("chat.archived_toast", &[("title", title)])
    };
    let undo_label = i18n.t("chat.undo");
    let close_label = i18n.t("ui.close");
    let bottom_offset = if activity_visible { 108. } else { 20. };
    let helper_size = theme.helper_size();
    let undo_t = controller.clone();
    let dismiss_t = controller.clone();
    type Ctrl = ConversationActionController;

    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .pb(px(bottom_offset))
            .px(px(24.))
            .flex()
            .items_end()
            .justify_end()
            .child(
                div()
                    .id("archive-undo-banner")
                    .occlude()
                    .role(Role::Status)
                    .max_w(px(420.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(theme.radius_card())
                    .bg(theme.card())
                    .border_1()
                    .border_color(theme.modal_border())
                    .shadow_md()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        ui::icons::archive()
                            .size(px(15.))
                            .flex_none()
                            .text_color(theme.muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .font(ui::ui_font())
                            .text_size(theme.body_size())
                            .line_height(theme.control_line_height())
                            .text_color(theme.ink())
                            .child(message),
                    )
                    .child(
                        ui::interactive(
                            "archive-undo-action",
                            undo_label.clone(),
                            &theme,
                        )
                        .flex_none()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(theme.radius_control())
                        .bg(theme.status_active_bg())
                        .font(ui::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.status_active())
                        .hover(|s| s.opacity(0.85))
                        .on_click(move |_event, _window, cx| {
                            undo_t.update(cx, Ctrl::undo_last_archive_inner);
                        })
                        .child(undo_label),
                    )
                    .child(
                        ui::IconButton::new(
                            "archive-undo-dismiss",
                            close_label,
                            ui::icons::x().size(px(13.)),
                        )
                        .size(ui::ControlSize::Small)
                        .on_click(
                            move |_event, _window, cx| {
                                dismiss_t
                                    .update(cx, Ctrl::dismiss_archive_undo);
                            },
                        ),
                    ),
            )
            .into_any_element(),
    )
}
