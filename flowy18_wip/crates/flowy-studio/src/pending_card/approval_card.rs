//! Interactive tool-approval card (`PendingCard::ToolApproval`).

use flowy_agent::CardSelection;
use flowy_ui as theme;
use gpui::{AnyElement, Context, div, prelude::*, px};

use super::{clamp_chars, stable_card_hash};
use crate::panel::StudioPanel;

const MAX_COMMAND_PREVIEW_CHARS: usize = 600;

impl StudioPanel {
    #[expect(
        clippy::too_many_arguments,
        reason = "maps 1:1 from PendingCard::ToolApproval fields plus routed owner"
    )]
    pub(super) fn render_tool_approval_card(
        &self,
        session_id: &str,
        root_session_id: &str,
        source_label: Option<&str>,
        card_id: &str,
        tool_name: &str,
        target_summary: &str,
        args_hash: &str,
        risk_reason: &str,
        command_preview: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let card_hash = stable_card_hash(&[session_id, card_id]);
        let resolving = self.is_session_resolving(session_id);
        let reason = crate::ports::redact_trace_text(risk_reason.trim());
        let target = crate::ports::redact_trace_text(target_summary.trim());
        let preview = clamp_chars(
            &crate::ports::redact_trace_text(command_preview.trim()),
            MAX_COMMAND_PREVIEW_CHARS,
        );
        let sid_ok = session_id.to_owned();
        let root_ok = root_session_id.to_owned();
        let cid_ok = card_id.to_owned();
        let hash_ok = args_hash.to_owned();
        let sid_no = session_id.to_owned();
        let root_no = root_session_id.to_owned();
        let cid_no = card_id.to_owned();
        let badge = match source_label {
            Some(src) => Some(format!("{src} \u{00b7} {tool_name}")),
            None => Some(tool_name.to_owned()),
        };

        let approval_a11y = if target.is_empty() {
            None
        } else {
            Some(format!(
                "{} · {}",
                self.t("card.tool_approval_title"),
                clamp_chars(&target, 28)
            ))
        };
        let focused = self.pending_card_focus.as_deref() == Some(card_id);
        self.pending_card_shell(
            ("pending-tool-approval-card", card_hash),
            "chat-pending-tool-approval-card",
            self.t("card.tool_approval_title"),
            approval_a11y,
            badge,
            focused,
        )
        .when(!reason.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.ink())
                    .whitespace_normal()
                    .child(crate::selectable::label(reason)),
            )
        })
        .when(!target.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(target)),
            )
        })
        .when(!preview.is_empty(), |card| {
            let pad_x = self.theme.space(10.);
            let pad_y = self.theme.space(6.);
            let ink = self.theme.ink();
            card.child(
                theme::scroll_area(
                    ("tool-approval-preview", card_hash),
                    &self.theme,
                )
                .a11y_label(self.t("a11y.scroll_tool_command_preview"))
                .debug_selector(|| "tool-approval-preview".to_owned())
                .w_full()
                .max_h_viewport(px(140.))
                .scrollbar_inset(px(6.))
                .rounded(self.theme.radius_control())
                .bg(self.theme.soft())
                .overflow_hidden()
                .viewport_style(move |s| {
                    s.px(pad_x)
                        .py(pad_y)
                        .text_xs()
                        .text_color(ink)
                        .whitespace_normal()
                })
                .child(crate::selectable::label(preview)),
            )
        })
        .child(theme::h_divider(&self.theme))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_end()
                .gap(self.theme.space(8.))
                .child(
                    theme::Button::new(
                        ("tool-approval-deny", card_hash),
                        self.t("card.tool_deny"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .min_width(px(72.))
                    .disabled(resolving)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            if panel.is_session_resolving(&sid_no) {
                                return;
                            }
                            panel.resolve_pending_card(
                                sid_no.clone(),
                                root_no.clone(),
                                cid_no.clone(),
                                CardSelection::DenyTool { reason: None },
                                cx,
                            );
                        }),
                    ),
                )
                .child(
                    theme::Button::new(
                        ("tool-approval-approve", card_hash),
                        self.t("card.tool_approve"),
                    )
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .min_width(px(72.))
                    .disabled(resolving)
                    .loading(resolving)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            if panel.is_session_resolving(&sid_ok) {
                                tracing::debug!(
                                    target: "flowy.studio.pending_card",
                                    session_id = %sid_ok,
                                    card_id = %cid_ok,
                                    "tool_approval_approve skipped: session resolving"
                                );
                                return;
                            }
                            let args_hash = panel
                                .tool_approval_args_hash(&sid_ok, &cid_ok)
                                .unwrap_or_else(|| hash_ok.clone());
                            if args_hash.is_empty() {
                                tracing::warn!(
                                    target: "flowy.studio.pending_card",
                                    session_id = %sid_ok,
                                    card_id = %cid_ok,
                                    "tool_approval_approve: no pending approval card"
                                );
                                panel.emit_notice(Some("notice.card_not_found"), cx);
                                return;
                            }
                            tracing::info!(
                                target: "flowy.studio.pending_card",
                                session_id = %sid_ok,
                                root_session_id = %root_ok,
                                card_id = %cid_ok,
                                "tool_approval_approve_click"
                            );
                            panel.resolve_pending_card(
                                sid_ok.clone(),
                                root_ok.clone(),
                                cid_ok.clone(),
                                CardSelection::ApproveTool { args_hash },
                                cx,
                            );
                        }),
                    ),
                ),
        )
        .into_any_element()
    }
}
