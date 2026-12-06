//! Dock task group header, flat session rows, hover action triggers,
//! attention subrows, and unread dot/pill badges.
//!
//! Renders purely from [`DockProps`] and dispatches session interactions via
//! [`DockActionHandler`].

use std::rc::Rc;

use flowy_agent::{AttentionItem, AttentionKind, AttentionSeverity};
use flowy_studio::AttentionNavTarget;
use flowy_ui as theme;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, FontWeight, MouseButton, MouseDownEvent, SharedString,
    Window, div, prelude::*, px,
};

use super::{
    DockAction, DockIcon, DockProps, body_line_height, on_hover_flag,
    running_dot, section_header, truncated_label,
};
use crate::notifications::SessionUnreadSummary;

struct ConversationRowSpec {
    row_id: String,
    session_id: String,
    title: String,
    selected: bool,
    pinned: bool,
    busy: bool,
    has_workspace: bool,
    attention: Option<AttentionSeverity>,
}

pub(super) fn render_task_section(
    props: &DockProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let open = props.tasks_open;
    let on_toggle = Rc::clone(&props.on_action);
    let mut section = div().child(section_header(
        props,
        "task-group-header",
        "dock.tasks",
        open,
        move |_event, window, cx| {
            on_toggle(DockAction::ToggleTasksSection, window, cx);
        },
        window,
        cx,
    ));
    if open {
        section = section.child(render_task_rows(props, window, cx));
    }
    section
}

fn render_task_rows(
    props: &DockProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let snapshot = &props.snapshot;
    let sessions: Vec<_> = snapshot
        .sessions
        .iter()
        .filter(|session| !session.archived)
        .cloned()
        .collect();
    if sessions.is_empty() {
        return div()
            .px_4()
            .py_1()
            .text_size(theme.body_size())
            .text_color(theme.muted())
            .child(props.i18n.t("dock.no_tasks"));
    }

    let session_ids: Vec<String> =
        sessions.iter().map(|s| s.id.clone()).collect();
    let flip = window.use_keyed_state("dock-task-flip", cx, |_, _| {
        theme::motion::FlipState::default()
    });
    flip.update(cx, |state, _| state.reconcile(&session_ids, 32.0));
    let policy = theme.motion_policy();
    let mut rows = v_flex();

    for (index, session) in sessions.into_iter().enumerate() {
        let session_id = session.id;
        let title = if session.title.is_empty() {
            props.i18n.t("dock.new_task")
        } else {
            session.title
        };
        let selected =
            snapshot.active_session.as_deref() == Some(session_id.as_str());
        let busy = snapshot.busy_ids.contains(&session_id);
        let items = snapshot
            .session_attentions
            .get(&session_id)
            .map_or(&[][..], Vec::as_slice);
        let severity = attention_severity_for(items);
        let flip_offset = flip.read(cx).offset_for(&session_id);
        let row = conversation_row(
            props,
            ConversationRowSpec {
                row_id: format!("task-{index}"),
                session_id: session_id.clone(),
                title,
                selected,
                pinned: session.pinned,
                busy,
                has_workspace: session.workspace_root.is_some(),
                attention: severity,
            },
            window,
            cx,
        );
        let row_with_sub = v_flex().child(row).when(!items.is_empty(), |col| {
            col.child(dock_attention_subrows(props, &session_id, items))
        });
        let row_el = theme::motion::flip_row(
            SharedString::from(format!(
                "task-flip-{session_id}-{}",
                flip_offset.map_or(0, |(epoch, _)| epoch)
            )),
            flip_offset,
            policy,
            row_with_sub,
        );
        rows = rows.child(row_el);
    }
    rows
}

fn conversation_row(
    props: &DockProps<'_>,
    spec: ConversationRowSpec,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let ConversationRowSpec {
        row_id,
        session_id,
        title,
        selected,
        pinned,
        busy,
        has_workspace,
        attention,
    } = spec;
    let leading = if has_workspace {
        theme::icons::folder()
    } else {
        DockIcon::Task.render()
    };
    let menu_open = props.open_session_menu_id == Some(session_id.as_str());
    let hovered = window.use_keyed_state(
        SharedString::from(format!("conversation-row-hovered-{session_id}")),
        cx,
        |_, _| false,
    );
    let show_menu = *hovered.read(cx) || menu_open;
    let unread = if busy {
        SessionUnreadSummary::default()
    } else {
        props.notifications.session_unread_summary(&session_id)
    };
    let unread_count = unread.total;
    let has_unread = unread_count > 0;
    let show_unread_badge =
        !busy && attention.is_none() && !show_menu && unread_count > 0;
    let a11y_label = if has_unread {
        if unread.automation > 0 {
            format!(
                "{title} ({unread_count}, {})",
                props.i18n.t("notifications.kind_automation")
            )
        } else {
            format!("{title} ({unread_count})")
        }
    } else {
        title.clone()
    };
    let open_id = session_id.clone();
    let right_id = session_id.clone();
    let on_context = Rc::clone(&props.on_action);
    let on_open = Rc::clone(&props.on_action);

    let bg = if selected || show_menu {
        theme.dock_selected()
    } else {
        theme.dock()
    };
    theme::interactive(row_id, a11y_label, &theme)
        .mx_2()
        .px(theme.space(8.))
        .py(theme.space(4.))
        .rounded(theme.radius_control())
        .h_flex()
        .gap_2()
        .bg(bg)
        .hover(move |row| row.bg(theme.dock_selected()))
        .on_hover(on_hover_flag(hovered))
        .debug_selector(|| "task-row".into())
        .child(leading)
        .child(
            truncated_label()
                .text_size(theme.body_size())
                .when(has_unread, |el| el.font_weight(FontWeight::BOLD))
                .child(title),
        )
        .when(pinned && !show_menu, |row| {
            row.child(
                theme::icons::pin().size(px(12.)).text_color(theme.muted()),
            )
        })
        .when_some(attention, |row, severity| {
            row.child(attention_dot(theme, severity))
        })
        .when(show_unread_badge, |row| {
            row.child(unread_badge(theme, unread_count))
        })
        .when(busy, |row| {
            row.child(running_dot(
                SharedString::from(format!("dock-running-{session_id}")),
                theme,
            ))
        })
        .when(show_menu, |row| {
            row.child(conversation_row_actions(props, window, &session_id))
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_context(
                    DockAction::OpenSessionMenuAt {
                        session_id: right_id.clone(),
                        position: event.position,
                    },
                    window,
                    cx,
                );
            },
        )
        .on_click(move |_event, window, cx| {
            on_open(DockAction::OpenSession(open_id.clone()), window, cx);
        })
}

fn dock_attention_subrows(
    props: &DockProps<'_>,
    session_id: &str,
    items: &[AttentionItem],
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let mut col = v_flex().ml_6().mr_2().mb_1().gap(px(2.));
    for (ix, item) in items.iter().take(4).enumerate() {
        let state_key = match item.kind {
            AttentionKind::PendingCard => "board.state_needs_approval",
            AttentionKind::NeedsVerification => {
                "chat.status_needs_verification"
            }
            AttentionKind::DeliveryFailed => "chat.status_delivery_failed",
            AttentionKind::Partial => "chat.status_partial",
            AttentionKind::LegacyCardlessWaiting => {
                "notice.legacy_waiting_no_card"
            }
            AttentionKind::Failed | AttentionKind::VerificationFailed => {
                "chat.status_error"
            }
        };
        let title_clean =
            flowy_studio::ports::redact_trace_text(item.title.trim());
        let label = if title_clean.is_empty() {
            props.i18n.t(state_key)
        } else {
            format!("{} · {title_clean}", props.i18n.t(state_key))
        };
        let nav_target = AttentionNavTarget::from_item(item);
        let dot = attention_dot(theme, item.severity);
        let a11y = props.i18n.tf(
            "a11y.sidebar_attention_target_titled",
            &[("title", label.as_str())],
        );
        let on_open = Rc::clone(&props.on_action);
        col = col.child(
            theme::interactive(
                SharedString::from(format!("dock-attn-{session_id}-{ix}")),
                a11y,
                &theme,
            )
            .debug_selector(|| "dock-attention-item".to_owned())
            .w_full()
            .min_w_0()
            .px(theme.space(6.))
            .py(px(2.))
            .rounded(theme.radius_control())
            .cursor_pointer()
            .hover(move |row| row.bg(theme.dock_hover()))
            .h_flex()
            .gap(px(6.))
            .child(dot)
            .child(
                truncated_label()
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .child(label),
            )
            .on_click(move |_event, window, cx| {
                on_open(
                    DockAction::OpenAttentionTarget(nav_target.clone()),
                    window,
                    cx,
                );
            }),
        );
    }
    col
}

/// The conversation's only right-hand button. It sits in the same slot as
/// the project's edit button, the rightmost action. Sized to match the row's
/// text line height because `ControlSize::Small` is taller and shifts the list
/// on hover.
fn conversation_row_actions(
    props: &DockProps<'_>,
    window: &Window,
    session_id: &str,
) -> impl IntoElement + use<> {
    let id = session_id.to_owned();
    let on_toggle = Rc::clone(&props.on_action);
    let hit = div()
        .id(format!("task-options-hit-{session_id}"))
        .flex_shrink_0()
        .child(
            theme::IconButton::new(
                format!("task-options-{session_id}"),
                props.i18n.t("library.more"),
                theme::icons::ellipsis(),
            )
            .disabled(props.conversation_delete_busy)
            .extent(body_line_height(props.theme, window))
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_toggle(
                    DockAction::ToggleSessionMenu(id.clone()),
                    window,
                    cx,
                );
            }),
        );
    div()
        .id(format!("task-actions-{session_id}"))
        .h_flex()
        .flex_shrink_0()
        .debug_selector(|| "task-actions".into())
        .child(theme::anchor_trigger(
            hit,
            format!("task-menu-trigger-{session_id}"),
            props.ui,
        ))
}

fn attention_severity_for(
    items: &[AttentionItem],
) -> Option<AttentionSeverity> {
    if items.iter().any(|i| i.severity == AttentionSeverity::Error) {
        Some(AttentionSeverity::Error)
    } else if !items.is_empty() {
        Some(AttentionSeverity::Warning)
    } else {
        None
    }
}

fn attention_dot(
    theme: ResolvedTheme,
    severity: AttentionSeverity,
) -> impl IntoElement + use<> {
    let color = match severity {
        AttentionSeverity::Error => theme.danger(),
        AttentionSeverity::Warning => theme.status_attention(),
    };
    div().size(px(6.)).flex_shrink_0().rounded_full().bg(color)
}

fn unread_badge(theme: ResolvedTheme, unread_count: usize) -> AnyElement {
    if unread_count <= 1 {
        div()
            .debug_selector(|| "dock-unread-dot".to_owned())
            .size(px(6.))
            .flex_shrink_0()
            .rounded_full()
            .bg(theme.accent())
            .into_any_element()
    } else {
        let label = if unread_count > 9 {
            "9+".to_owned()
        } else {
            unread_count.to_string()
        };
        div()
            .debug_selector(|| "dock-unread-pill".to_owned())
            .min_w(px(16.))
            .h(px(16.))
            .px(px(4.))
            .flex_shrink_0()
            .rounded(theme.radius_pill())
            .bg(theme.accent())
            .text_color(theme.on_accent())
            .font(theme::ui_font())
            .text_size(px(10.))
            .line_height(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .h_flex()
            .justify_center()
            .child(label)
            .into_any_element()
    }
}
