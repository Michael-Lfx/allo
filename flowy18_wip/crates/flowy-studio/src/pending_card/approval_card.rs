//! Interactive tool-approval card (`PendingCard::ToolApproval`).

use std::sync::Arc;

use flowy_agent::CardSelection;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, div, prelude::*, px};

use super::{
    PendingCardAction, PendingCardActionHandler, PendingCardsSlotProps,
    clamp_chars, pending_card_shell, stable_card_hash,
};

const MAX_COMMAND_PREVIEW_CHARS: usize = 600;

pub(super) struct ToolApprovalCardInput<'a> {
    pub(super) session_id: &'a str,
    pub(super) root_session_id: &'a str,
    pub(super) source_label: Option<&'a str>,
    pub(super) card_id: &'a str,
    pub(super) tool_name: &'a str,
    pub(super) target_summary: &'a str,
    pub(super) args_hash: &'a str,
    pub(super) risk_reason: &'a str,
    pub(super) command_preview: &'a str,
}

pub(super) fn render_tool_approval_card(
    input: ToolApprovalCardInput<'_>,
    props: &PendingCardsSlotProps,
    theme: theme::ResolvedTheme,
    on_action: &PendingCardActionHandler,
) -> AnyElement {
    let card_hash = stable_card_hash(&[input.session_id, input.card_id]);
    let resolving = props.is_session_resolving(input.session_id);
    let raw_reason = crate::ports::redact_trace_text(input.risk_reason.trim());
    let reason = match approval_reason_key(&raw_reason) {
        Some(key) => props.i18n.t(key),
        None => raw_reason,
    };
    let target = crate::ports::redact_trace_text(input.target_summary.trim());
    let preview = clamp_chars(
        &crate::ports::redact_trace_text(input.command_preview.trim()),
        MAX_COMMAND_PREVIEW_CHARS,
    );
    let sid_ok = input.session_id.to_owned();
    let root_ok = input.root_session_id.to_owned();
    let cid_ok = input.card_id.to_owned();
    let hash_ok = input.args_hash.to_owned();
    let sid_no = input.session_id.to_owned();
    let root_no = input.root_session_id.to_owned();
    let cid_no = input.card_id.to_owned();
    let tool_name = input.tool_name;
    let badge = match input.source_label {
        Some(src) => Some(format!("{src} \u{00b7} {tool_name}")),
        None => Some(tool_name.to_owned()),
    };

    let approval_a11y = if target.is_empty() {
        None
    } else {
        Some(format!(
            "{} · {}",
            props.i18n.t("card.tool_approval_title"),
            clamp_chars(&target, 28)
        ))
    };
    let focused = props.focused_card_id.as_deref() == Some(input.card_id);
    let on_deny = Arc::clone(on_action);
    let on_approve = Arc::clone(on_action);

    pending_card_shell(
        theme,
        ("pending-tool-approval-card", card_hash),
        "chat-pending-tool-approval-card",
        props.i18n.t("card.tool_approval_title"),
        approval_a11y,
        badge,
        focused,
    )
    .when(!reason.is_empty(), |card| {
        card.child(
            div()
                .text_size(theme.caption_size())
                .text_color(theme.ink())
                .whitespace_normal()
                .child(crate::selectable::label(reason)),
        )
    })
    .when(!target.is_empty(), |card| {
        card.child(
            div()
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(crate::selectable::label(target)),
        )
    })
    .when(!preview.is_empty(), |card| {
        let pad_x = theme.space(10.);
        let pad_y = theme.space(6.);
        let ink = theme.ink();
        card.child(
            theme::scroll_area(("tool-approval-preview", card_hash), &theme)
                .a11y_label(props.i18n.t("a11y.scroll_tool_command_preview"))
                .debug_selector(|| "tool-approval-preview".to_owned())
                .w_full()
                .max_h_viewport(px(140.))
                .scrollbar_inset(px(6.))
                .rounded(theme.radius_control())
                .bg(theme.soft())
                .overflow_hidden()
                .viewport_style(move |s| {
                    s.px(pad_x)
                        .py(pad_y)
                        .text_size(theme.caption_size())
                        .text_color(ink)
                        .whitespace_normal()
                })
                .child(crate::selectable::label(preview)),
        )
    })
    .child(theme::h_divider())
    .child(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(theme.space(8.))
            .child(
                theme::Button::new(
                    ("tool-approval-deny", card_hash),
                    props.i18n.t("card.tool_deny"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .min_width(px(72.))
                .disabled(resolving)
                .on_click(move |_, window, cx| {
                    if resolving {
                        return;
                    }
                    on_deny(
                        PendingCardAction::ResolveCard {
                            session_id: sid_no.clone(),
                            root_session_id: root_no.clone(),
                            card_id: cid_no.clone(),
                            selection: CardSelection::DenyTool { reason: None },
                        },
                        window,
                        cx,
                    );
                }),
            )
            .child(
                theme::Button::new(
                    ("tool-approval-approve", card_hash),
                    props.i18n.t("card.tool_approve"),
                )
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Small)
                .min_width(px(72.))
                .disabled(resolving)
                .loading(resolving)
                .on_click(move |_, window, cx| {
                    if resolving {
                        tracing::debug!(
                            target: "flowy.studio.pending_card",
                            session_id = %sid_ok,
                            card_id = %cid_ok,
                            "tool_approval_approve skipped: session resolving"
                        );
                        return;
                    }
                    on_approve(
                        PendingCardAction::ResolveCard {
                            session_id: sid_ok.clone(),
                            root_session_id: root_ok.clone(),
                            card_id: cid_ok.clone(),
                            selection: CardSelection::ApproveTool {
                                args_hash: hash_ok.clone(),
                            },
                        },
                        window,
                        cx,
                    );
                }),
            ),
    )
    .into_any_element()
}

fn approval_reason_key(reason: &str) -> Option<&'static str> {
    let upper = reason.to_ascii_uppercase();
    if upper == "UNVERIFIED_COMMAND_CONFIRM_REQUIRED" {
        Some("card.reason_unverified_command")
    } else if upper.contains("EXTERNAL_DIR") || upper.contains("WRITE_SCOPE") {
        Some("card.reason_outside_project")
    } else if upper.contains("IRREVERSIBLE")
        || upper.contains("ROLLBACK")
        || upper.contains("PERMANENT_DELETE")
        || upper.starts_with("PERMANENT DELETION OF ")
        || upper.starts_with("DESTRUCTIVE GIT COMMAND ")
    {
        Some("card.reason_irreversible_original")
    } else if upper.contains("GUARDIAN")
        || upper.contains("REVIEW")
        || upper.contains("ESCALAT")
    {
        Some("card.reason_review_escalated")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::approval_reason_key;

    #[test]
    fn unverified_command_explains_what_to_check() {
        use flowy_i18n::{I18n, Locale};
        let key =
            approval_reason_key("UNVERIFIED_COMMAND_CONFIRM_REQUIRED").unwrap();
        let mut i18n = I18n::embedded("Flowy");
        for (locale, expected) in
            [(Locale::ZhCn, "访问范围"), (Locale::En, "which files")]
        {
            i18n.set_locale(locale);
            assert!(i18n.t(key).contains(expected));
        }
    }

    #[test]
    fn approval_reasons_map_to_plain_language() {
        assert_eq!(
            approval_reason_key("UNVERIFIED_COMMAND_CONFIRM_REQUIRED"),
            Some("card.reason_unverified_command")
        );
        assert_eq!(
            approval_reason_key("EXTERNAL_DIR_CONFIRM: folder"),
            Some("card.reason_outside_project")
        );
        assert_eq!(
            approval_reason_key("EXCEEDS_ROLLBACK_RESERVE"),
            Some("card.reason_irreversible_original")
        );
        assert_eq!(
            approval_reason_key("GUARDIAN_ESCALATE"),
            Some("card.reason_review_escalated")
        );
        assert_eq!(approval_reason_key("ordinary shell ask"), None);
        assert_eq!(
            approval_reason_key(
                "It can read or modify files outside the workspace"
            ),
            None
        );
    }
}
