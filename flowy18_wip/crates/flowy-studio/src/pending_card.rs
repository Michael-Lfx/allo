//! Persistent interactive decision cards (`PendingCard::Disambiguation` and
//! `PendingCard::ToolApproval`) and honest stop-handoff summary rendered above
//! the composer.
//!
//! All state mutations go strictly through `AgentHandle::apply_card_action`
//! (`CardAction::ResolveCard`); this module never touches kernel storage.

use flowy_agent::{
    AttentionItem, AttentionKind, AttentionSeverity, BranchHeartbeat,
    CardAction, CardSelection, DisambiguationOption, PendingCard,
    StopHandoffManifest, TurnStatus,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Stateful, div, prelude::*,
    px,
};

use crate::panel::StudioPanel;

const MAX_COMMAND_PREVIEW_CHARS: usize = 600;

/// Deterministic 64-bit FNV-1a hash so element IDs derive from stable
/// `(session_id, card_id, subkey)` tuples instead of positional list indices.
fn stable_card_hash(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\u{2026}")
    } else {
        head
    }
}

pub fn public_tool_stage_key(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let head = lower.split([':', ' ', '\t', '(', '/']).next().unwrap_or("");
    match head {
        "read_file" | "glob" | "grep" | "list_dir" | "find_files"
        | "tool_search" | "query_work_status" => {
            Some("chat.progress_searching_workspace")
        }
        "write_file" | "edit_file" | "create_deck" => {
            Some("chat.progress_updating_files")
        }
        "verify_deck" | "verify_artifact" => {
            Some("chat.progress_checking_deliverables")
        }
        "publish_file" => Some("chat.status_saving_files"),
        "web_search" | "fetch_url" => Some("chat.progress_fetching_web"),
        "powershell" | "bash" | "shell" | "curl" => {
            if lower.contains("http://")
                || lower.contains("https://")
                || lower.contains("curl")
                || lower.contains("invoke-webrequest")
                || lower.contains("invoke-restmethod")
                || lower.contains("fetch")
            {
                Some("chat.progress_fetching_web")
            } else {
                Some("chat.progress_running_task")
            }
        }
        "dispatch_work" | "control_work" | "manage_work" => {
            Some("chat.bg_task_running")
        }
        "ask_user_choice" => Some("chat.status_waiting_for_user"),
        _ if lower.contains("http://") || lower.contains("https://") => {
            Some("chat.progress_fetching_web")
        }
        _ if lower.contains("sessions/workspaces/w-")
            || lower.contains("sessions\\workspaces\\w-")
            || head.starts_with("w-")
            || head.starts_with("rcpt-")
            || head.starts_with("pt-") =>
        {
            Some("chat.progress_running_task")
        }
        _ => None,
    }
}

pub fn sanitize_public_progress_segment(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean_name = trimmed.strip_suffix(" (error)").unwrap_or(trimmed).trim();
    if let Some(key) = public_tool_stage_key(clean_name) {
        let localized = t(key);
        let localized = localized.trim();
        return (!localized.is_empty()).then(|| localized.to_owned());
    }
    let dejargoned = flowy_agent::sanitize_user_facing_text(clean_name);
    let safe = crate::ports::redact_trace_text(dejargoned.trim());
    let safe = safe.trim();
    if safe.is_empty()
        || safe.starts_with("w-")
        || safe.starts_with("rcpt-")
        || safe.starts_with("pt-")
    {
        None
    } else {
        Some(safe.to_owned())
    }
}

pub fn sanitize_public_error_summary(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return t("chat.error_retry_generic");
    }
    if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
        return t("chat.status_waiting_for_user");
    }
    if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
        return t("board.state_needs_approval");
    }
    if trimmed.starts_with("chat.")
        || trimmed.starts_with("notice.")
        || trimmed.starts_with("board.")
    {
        return t(trimmed);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("max_tool_turns_reached")
        || lower.contains("max tool turn")
    {
        return t("chat.error_turn_limit_reached");
    }
    if lower.contains("same_error_circuit_breaker") {
        return t("chat.error_retry_generic");
    }
    if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("deadline elapsed")
    {
        return t("chat.error_retry_timeout");
    }
    if lower.contains("error sending request")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("dns")
        || lower.contains("network")
        || lower.contains("unreachable")
        || lower.contains("unexpected eof")
        || lower.contains("broken pipe")
        || lower.contains("429")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("rate limit")
    {
        return t("chat.error_retry_network");
    }
    if lower.contains("powershell")
        || lower.contains("bash:")
        || lower.contains("sessions/workspaces/")
        || lower.contains("sessions\\workspaces\\")
        || lower.contains("unknown tool")
        || lower.contains("unknown_tool")
        || lower.contains("tool_not_allowed")
        || lower.contains("object_ownership_denied")
        || lower.contains("artifact_not_accessible")
        || lower.contains("artifact_read_disallowed")
        || lower.contains("invalid_args")
        || lower.contains("permission denied")
        || lower.contains("permission_denied")
        || lower.contains("sandbox")
        || lower.contains("c:\\")
        || lower.contains("/users/")
        || lower.contains("/tmp/")
        || lower.contains("panicked at")
        || lower.contains("stack backtrace")
        || lower.contains("exit code")
        || lower.starts_with("w-")
        || lower.starts_with("rcpt-")
        || lower.starts_with("pt-")
    {
        return t("chat.error_retry_generic");
    }
    let cleaned = flowy_agent::sanitize_user_facing_text(trimmed);
    let safe = crate::ports::redact_trace_text(cleaned.trim());
    let final_msg = safe.trim();
    if final_msg.is_empty() {
        t("chat.error_retry_generic")
    } else {
        final_msg.to_owned()
    }
}

/// Formats the current action of a live [`BranchHeartbeat`] into one localized
/// status phrase using existing locale keys (never leaking raw English
/// observer literals, tool names, or sandbox paths).
#[must_use]
pub fn localize_heartbeat_action(
    heartbeat: &BranchHeartbeat,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let action = heartbeat.current_action.trim();
    match action {
        "" => {
            if heartbeat.awaiting_evidence {
                let waiting = t("card.heartbeat_waiting");
                let waiting = waiting.trim();
                (!waiting.is_empty()).then(|| waiting.to_owned())
            } else {
                None
            }
        }
        "thinking" | "reasoning" => Some(t("chat.thinking")),
        "saving_files" => Some(t("chat.status_saving_files")),
        "waiting_for_user" => Some(t("chat.status_waiting_for_user")),
        "stopping" => Some(t("chat.status_stopping")),
        "evaluating tool evidence" => {
            let status = t("chat.status_running");
            if let Some(safe) = heartbeat
                .last_completed
                .as_deref()
                .and_then(|last| sanitize_public_progress_segment(last, t))
            {
                return Some(format!("{safe} \u{00b7} {status}"));
            }
            Some(status)
        }
        other => sanitize_public_progress_segment(other, t).map(|safe| {
            format!("{safe} \u{00b7} {}", t("chat.status_running"))
        }),
    }
}

/// Formats a live [`BranchHeartbeat`] for multi-work pills and rows using
/// localized observer actions (and omitting raw English `next_check_hint`,
/// internal tool names, and sandbox paths).
#[must_use]
pub fn format_heartbeat_line_localized(
    heartbeat: &BranchHeartbeat,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let action = localize_heartbeat_action(heartbeat, t);
    let last = (heartbeat.current_action.trim() != "evaluating tool evidence")
        .then(|| {
            heartbeat
                .last_completed
                .as_deref()
                .and_then(|last| sanitize_public_progress_segment(last, t))
        })
        .flatten();
    match (last, action) {
        (Some(last), Some(action)) if last != action => {
            Some(format!("{last} \u{00b7} {action}"))
        }
        (Some(last), _) => Some(last),
        (None, action) => action,
    }
}

impl StudioPanel {
    fn is_session_resolving(&self, session_id: &str) -> bool {
        self.resolving_cards
            .iter()
            .any(|(sid, _)| sid == session_id)
    }

    fn tool_approval_args_hash(
        &self,
        session_id: &str,
        card_id: &str,
    ) -> Option<String> {
        self.agent
            .session_pending_cards(session_id)
            .into_iter()
            .find(|card| card.card_id() == card_id)
            .and_then(|card| match card {
                PendingCard::ToolApproval { args_hash, .. } => {
                    (!args_hash.is_empty()).then_some(args_hash)
                }
                PendingCard::Disambiguation { .. } => None,
            })
    }

    fn card_resolve_should_surface_notice(
        &self,
        owner_session_id: &str,
        root_session_id: &str,
    ) -> bool {
        let active = self.agent.active_session_id();
        let Some(active) = active.as_deref() else {
            return true;
        };
        active == owner_session_id
            || active == root_session_id
            || self.agent.root_session_id(owner_session_id).as_str() == active
    }

    fn pending_card_shell(
        &self,
        id: (&'static str, u64),
        debug_sel: &'static str,
        title: String,
        a11y_title: Option<String>,
        badge: Option<String>,
        focused: bool,
    ) -> Stateful<gpui::Div> {
        let header_title = div()
            .flex()
            .items_center()
            .gap(self.theme.space(6.))
            .child(
                theme::icons::circle_alert()
                    .size(px(14.))
                    .text_color(self.theme.status_attention()),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(crate::selectable::label(title.clone())),
            );
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(self.theme.space(8.))
            .child(header_title)
            .when_some(badge, |row, tag| {
                row.child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(self.theme.radius_control())
                        .bg(self.theme.soft())
                        .text_xs()
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(tag)),
                )
            });
        div()
            .id(id)
            .debug_selector(move || debug_sel.to_owned())
            .role(gpui::Role::Alert)
            .aria_label(a11y_title.unwrap_or(title))
            .w_full()
            .rounded(self.theme.radius_card())
            .when(focused, |el| {
                el.border_2()
                    .border_color(self.theme.status_attention())
                    .bg(self.theme.status_attention_bg())
            })
            .when(!focused, |el| {
                el.border_1()
                    .border_color(self.theme.status_attention().opacity(0.45))
                    .bg(self.theme.card())
            })
            .shadow_xs()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(header)
    }

    /// Renders stale target notice, persisted pending decision cards (scrolled
    /// & focus-tracked), and cardless attention banners (`待核实` / `失败` / `旧无卡等待`)
    /// above the composer.
    pub(crate) fn pending_cards_slot(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(session_id) = self.agent.active_session_id() else {
            return div().into_any_element();
        };
        let routed_cards = self.agent.root_pending_cards(&session_id);
        let stale_notice = self
            .stale_attention_notice
            .as_ref()
            .filter(|n| n.root_session_id == session_id);
        let cardless_attns: Vec<&AttentionItem> = self
            .active_attentions
            .iter()
            .filter(|item| item.kind != AttentionKind::PendingCard)
            .collect();
        if stale_notice.is_none()
            && routed_cards.is_empty()
            && cardless_attns.is_empty()
        {
            return div().into_any_element();
        }
        let mut slot =
            div().w_full().flex().flex_col().items_center().gap(px(6.));
        if let Some(stale) = stale_notice {
            slot = slot.child(self.render_stale_attention_banner(stale, cx));
        }
        if !routed_cards.is_empty() {
            slot = slot.child(self.render_pending_cards_stack(
                &session_id,
                routed_cards,
                cx,
            ));
        }
        if !cardless_attns.is_empty() {
            slot = slot.child(
                self.render_cardless_attentions_banner(&cardless_attns, cx),
            );
        }
        slot.into_any_element()
    }

    fn render_stale_attention_banner(
        &self,
        stale: &crate::work_actions::StaleAttentionNotice,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let heading = self.t(stale.detail_key);
        let detail = self.t("notice.target_card_resolved_hint");
        let title = crate::ports::redact_trace_text(stale.title.trim());
        let owner_sid = stale.owner_session_id.clone();
        let owner_title = title.clone();
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("chat-stale-target-banner")
                    .debug_selector(|| "chat-stale-target-banner".to_owned())
                    .role(gpui::Role::Alert)
                    .aria_label(heading.clone())
                    .flex_1()
                    .min_w_0()
                    .max_w(px(crate::STAGE_MAX_W))
                    .mx(self.theme.space(32.))
                    .px(self.theme.space(12.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft().opacity(0.65))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(self.theme.space(6.))
                                    .min_w_0()
                                    .child(
                                        theme::icons::circle_alert()
                                            .size(px(14.))
                                            .flex_none()
                                            .text_color(self.theme.muted()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(self.theme.ink())
                                            .whitespace_normal()
                                            .child(if title.is_empty() {
                                                heading
                                            } else {
                                                format!("{heading} · {title}")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .when_some(owner_sid, |row, sid| {
                                        row.child(
                                            theme::Button::new(
                                                "stale-target-inspect",
                                                self.t(
                                                    "chat.attention_inspect_reason",
                                                ),
                                            )
                                            .variant(
                                                theme::ControlVariant::Secondary,
                                            )
                                            .size(theme::ControlSize::Small)
                                            .render(
                                                &self.theme,
                                                cx.listener(
                                                    move |panel, _, _, cx| {
                                                        panel.open_work_inspector(
                                                            crate::drawer::InspectedWork::Session {
                                                                id: sid.clone(),
                                                                title: owner_title.clone(),
                                                            },
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            ),
                                        )
                                    })
                                    .child(
                                        theme::IconButton::new(
                                            "stale-target-close",
                                            self.t("a11y.stale_notice_close"),
                                            theme::icons::x(),
                                        )
                                        .size(theme::ControlSize::Small)
                                        .render(
                                            &self.theme,
                                            cx.listener(|panel, _, _, cx| {
                                                panel.clear_stale_attention_notice(
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(detail)),
                    ),
            )
            .into_any_element()
    }

    fn resolve_attention_copy(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if trimmed.starts_with("notice.")
            || trimmed.starts_with("chat.")
            || trimmed.starts_with("verify.")
        {
            self.t(trimmed)
        } else if let Some(rest) = trimmed.strip_prefix("verify.card.failed: ")
        {
            format!(
                "{}: {}",
                self.t("verify.card.failed"),
                crate::ports::redact_trace_text(rest)
            )
        } else {
            crate::ports::redact_trace_text(trimmed)
        }
    }

    const fn attention_badge_spec(kind: AttentionKind) -> &'static str {
        match kind {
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
        }
    }

    fn render_cardless_attentions_banner(
        &self,
        items: &[&AttentionItem],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut stack = div()
            .id("chat-cardless-attention-stack")
            .debug_selector(|| "chat-cardless-attention-stack".to_owned())
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .mx(self.theme.space(32.))
            .flex()
            .flex_col()
            .gap(px(6.));
        for item in items {
            let hash =
                stable_card_hash(&[&item.owner_session_id, &item.event_key]);
            let is_err = item.severity == AttentionSeverity::Error;
            let badge_text = self.t(Self::attention_badge_spec(item.kind));
            let (fg, bg, border) = if is_err {
                (
                    self.theme.danger(),
                    self.theme.danger_bg(),
                    self.theme.danger().opacity(0.45),
                )
            } else {
                (
                    self.theme.status_attention(),
                    self.theme.status_attention_bg(),
                    self.theme.status_attention().opacity(0.45),
                )
            };
            let title = crate::ports::redact_trace_text(item.title.trim());
            let heading = if title.is_empty() {
                badge_text.clone()
            } else {
                format!("{badge_text} · {title}")
            };
            let expanded = self.expanded_reason_keys.contains(&item.event_key);
            let reason_key = item.event_key.clone();
            let dismiss_sid = item.root_session_id.clone();
            let dismiss_key = item.event_key.clone();
            let dismiss_busy =
                self.dismissing_attentions.contains(&item.event_key);
            let inspect_sid = item.owner_session_id.clone();
            let inspect_title = title.clone();
            let retry_receipt_id = item.receipt_id.clone();
            let retry_deliv_sid = item.owner_session_id.clone();
            let retry_submission_id = item.submission_id.clone();
            let revise_root = item.root_session_id.clone();
            let revise_wid = item.owner_session_id.clone();
            let revise_title = title.clone();
            let reason_a11y = self.tf(
                "a11y.attention_reason_titled",
                &[("title", heading.as_str())],
            );
            let dismiss_a11y = self.tf(
                "a11y.attention_dismiss_titled",
                &[("title", heading.as_str())],
            );

            let reason_body = self.resolve_attention_copy(&item.reason);
            let policy_hint = match item.kind {
                AttentionKind::NeedsVerification => {
                    Some(self.t("chat.attention_blocked_hint"))
                }
                AttentionKind::LegacyCardlessWaiting => {
                    Some(self.t("notice.legacy_waiting_detail"))
                }
                _ if item.capabilities.retry_blocked_reason
                    == Some("notice.retry_deterministic_blocked") =>
                {
                    Some(self.t("chat.attention_deterministic_hint"))
                }
                _ => None,
            };

            let mut card = div()
                .id(("chat-cardless-attn", hash))
                .debug_selector(|| "chat-cardless-attention-card".to_owned())
                .role(gpui::Role::Alert)
                .aria_label(heading)
                .w_full()
                .px(self.theme.space(12.))
                .py(self.theme.space(8.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(border)
                .bg(self.theme.card())
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(self.theme.space(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(self.theme.space(6.))
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(7.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(fg),
                                )
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(self.theme.radius_pill())
                                        .bg(bg)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(fg)
                                        .child(crate::selectable::label(
                                            badge_text,
                                        )),
                                )
                                .when(!title.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .min_w_0()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(self.theme.ink())
                                            .whitespace_normal()
                                            .child(crate::selectable::label(
                                                title.clone(),
                                            )),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    theme::Button::new(
                                        ("cardless-attn-reason", hash),
                                        self.t("chat.attention_inspect_reason"),
                                    )
                                    .a11y_label(reason_a11y)
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.toggle_attention_reason(
                                                reason_key.clone(),
                                                cx,
                                            );
                                        }),
                                    ),
                                )
                                .when(item.capabilities.can_dismiss, |row| {
                                    row.child(
                                        theme::Button::new(
                                            ("cardless-attn-dismiss", hash),
                                            self.t("chat.attention_dismiss"),
                                        )
                                        .a11y_label(dismiss_a11y)
                                        .variant(theme::ControlVariant::Ghost)
                                        .size(theme::ControlSize::Small)
                                        .disabled(dismiss_busy)
                                        .render(
                                            &self.theme,
                                            cx.listener(
                                                move |panel, _, _, cx| {
                                                    panel.dismiss_attention(
                                                        dismiss_sid.clone(),
                                                        dismiss_key.clone(),
                                                        cx,
                                                    );
                                                },
                                            ),
                                        ),
                                    )
                                }),
                        ),
                );
            if expanded {
                let mut detail = div()
                    .w_full()
                    .p(self.theme.space(10.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft().opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap(px(4.));
                if !reason_body.is_empty() {
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::label(reason_body)),
                    );
                }
                if let Some(hint) = policy_hint {
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(fg)
                            .whitespace_normal()
                            .child(crate::selectable::label(hint)),
                    );
                }
                if !item.known_results.is_empty() {
                    let known = item
                        .known_results
                        .iter()
                        .map(|s| crate::ports::redact_trace_text(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(format!(
                                "{}: {known}",
                                self.t("chat.attention_known_results")
                            ))),
                    );
                }
                if !item.missing_items.is_empty() {
                    let missing = item
                        .missing_items
                        .iter()
                        .map(|s| crate::ports::redact_trace_text(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(format!(
                                "{}: {missing}",
                                self.t("chat.attention_missing_items")
                            ))),
                    );
                }
                // Alternative actions precede the single Primary action in reading order.
                let mut actions_row = div()
                    .w_full()
                    .pt(px(2.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.));
                let mut has_action = false;
                if item.owner_role == flowy_agent::SessionRole::Worker {
                    has_action = true;
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-open-inspector", hash),
                            self.t("drawer.reason_title"),
                        )
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.open_work_inspector(
                                    crate::drawer::InspectedWork::Session {
                                        id: inspect_sid.clone(),
                                        title: inspect_title.clone(),
                                    },
                                    cx,
                                );
                            }),
                        ),
                    );
                }
                if item.capabilities.can_revise {
                    has_action = true;
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-revise", hash),
                            self.t("chat.bg_work_revise"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.begin_work_revision(
                                    &revise_root,
                                    &revise_wid,
                                    revise_title.clone(),
                                    cx,
                                );
                            }),
                        ),
                    );
                }
                if item.capabilities.can_retry_receipt
                    && let Some(rid) = retry_receipt_id.clone()
                {
                    has_action = true;
                    let variant = if item.capabilities.can_retry_delivery {
                        theme::ControlVariant::Secondary
                    } else {
                        theme::ControlVariant::Primary
                    };
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-retry-rcpt", hash),
                            self.t("board.retry_dead_receipt"),
                        )
                        .variant(variant)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.retry_dead_receipt(&rid, cx);
                            }),
                        ),
                    );
                }
                if item.capabilities.can_retry_delivery {
                    has_action = true;
                    let receipt = retry_receipt_id;
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-retry-deliv", hash),
                            self.t("chat.attention_retry_delivery"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(receipt) = receipt.as_deref() {
                                    panel.retry_dead_receipt(receipt, cx);
                                } else {
                                    panel.retry_delivery_for_session(
                                        &retry_deliv_sid,
                                        retry_submission_id.clone(),
                                        cx,
                                    );
                                }
                            }),
                        ),
                    );
                }
                if !has_action {
                    actions_row = actions_row.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                self.t("chat.attention_none_action"),
                            )),
                    );
                }
                detail = detail.child(actions_row);
                card = card.child(detail);
            }
            stack = stack.child(card);
        }
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(stack)
            .into_any_element()
    }

    pub(crate) fn render_pending_cards_stack(
        &self,
        session_id: &str,
        routed_cards: Vec<flowy_agent::RoutedPendingCard>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let child_titles: std::collections::HashMap<String, String> =
            if self.agent.session_role(session_id)
                == flowy_agent::SessionRole::Router
            {
                self.agent
                    .child_works(session_id)
                    .into_iter()
                    .map(|w| (w.work_id, w.title))
                    .collect()
            } else {
                std::collections::HashMap::new()
            };
        let pad_x = self.theme.space(32.);
        let pad_b = self.theme.space(8.);
        let gap = self.theme.space(8.);
        let mut stack = theme::scroll_area("pending-cards-stack", &self.theme)
            .track_scroll(&self.pending_cards_scroll)
            .a11y_label(self.t("a11y.scroll_pending_cards"))
            .debug_selector(|| "pending-cards-stack".to_owned())
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .max_h_viewport(px(320.))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| {
                s.px(pad_x).pb(pad_b).flex().flex_col().gap(gap)
            });
        for routed in &routed_cards {
            let owner_id = routed.owner_session_id.as_str();
            let root_id = routed.root_session_id.as_str();
            let cid = routed.card.card_id().to_owned();
            let slot_hash = stable_card_hash(&[owner_id, &cid, "slot"]);
            let slot_sel = format!("pending-card-slot-{cid}");
            let focus_handle =
                self.pending_card_focus_handles.get(&cid).cloned();
            let source_label = (routed.owner_role
                == flowy_agent::SessionRole::Worker)
                .then(|| {
                    let raw_title = child_titles
                        .get(owner_id)
                        .filter(|t| {
                            !t.trim().is_empty() && !t.trim().starts_with("w-")
                        })
                        .map_or_else(
                            || self.t("chat.bg_task_fallback"),
                            |t| crate::ports::redact_trace_text(t),
                        );
                    self.tf("card.from_work", &[("title", &raw_title)])
                });
            let card_el = match &routed.card {
                PendingCard::Disambiguation {
                    card_id,
                    prompt,
                    impact_boundary,
                    options,
                    allow_multi,
                    ..
                } => self.render_disambiguation_card(
                    owner_id,
                    root_id,
                    source_label.as_deref(),
                    card_id,
                    prompt,
                    impact_boundary,
                    options,
                    *allow_multi,
                    cx,
                ),
                PendingCard::ToolApproval {
                    card_id,
                    tool_name,
                    target_summary,
                    args_hash,
                    risk_reason,
                    command_preview,
                    ..
                } => self.render_tool_approval_card(
                    owner_id,
                    root_id,
                    source_label.as_deref(),
                    card_id,
                    tool_name,
                    target_summary,
                    args_hash,
                    risk_reason,
                    command_preview,
                    cx,
                ),
            };
            stack = stack.child(
                div()
                    .id(("pending-card-slot", slot_hash))
                    .debug_selector(move || slot_sel)
                    .w_full()
                    .when_some(focus_handle, |el, fh| {
                        el.track_focus(&fh).tab_stop(true)
                    })
                    .child(card_el),
            );
        }
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(stack)
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "maps 1:1 from PendingCard::Disambiguation fields plus routed owner"
    )]
    fn render_disambiguation_card(
        &self,
        session_id: &str,
        root_session_id: &str,
        source_label: Option<&str>,
        card_id: &str,
        prompt: &str,
        impact_boundary: &str,
        options: &[DisambiguationOption],
        allow_multi: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let card_hash = stable_card_hash(&[session_id, card_id]);
        let resolving = self.is_session_resolving(session_id);
        let card_key = (session_id.to_owned(), card_id.to_owned());
        let selected_ids: Vec<String> = self
            .pending_card_selected
            .get(&card_key)
            .map_or_default(|ids| {
                ids.iter()
                    .filter(|oid| {
                        options.iter().any(|opt| &opt.object_id == *oid)
                    })
                    .cloned()
                    .collect()
            });

        let mut option_list = div().w_full().flex().flex_col().gap(px(6.));
        if options.is_empty() {
            option_list = option_list.child(
                div()
                    .w_full()
                    .px(self.theme.space(10.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.5))
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.t("card.disambig_empty_hint"),
                    )),
            );
        }
        for option in options {
            let is_selected = selected_ids.contains(&option.object_id);
            let sid = session_id.to_owned();
            let root_session_id_opt = root_session_id.to_owned();
            let cid = card_id.to_owned();
            let oid = option.object_id.clone();
            let opt_hash = stable_card_hash(&[session_id, card_id, &oid]);
            let ext_tag = option.extension.trim().to_ascii_uppercase();
            let label = crate::ports::redact_trace_text(option.label.trim());
            let anchor =
                crate::ports::redact_trace_text(option.anchor_summary.trim());
            let hover_border = if is_selected {
                self.theme.status_active()
            } else {
                self.theme.control_border_hover()
            };
            option_list = option_list.child(
                theme::interactive(
                    ("disambig-opt", opt_hash),
                    SharedString::from(label.clone()),
                    &self.theme,
                )
                .w_full()
                .min_w_0()
                .px(self.theme.space(12.))
                .py(self.theme.space(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if is_selected {
                    self.theme.status_active()
                } else {
                    self.theme.control_border()
                })
                .bg(if is_selected {
                    self.theme.status_active_bg()
                } else {
                    self.theme.canvas()
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(self.theme.space(8.))
                .when(resolving, |row| row.opacity(0.6))
                .when(!resolving, move |row| {
                    row.cursor_pointer().hover(move |style| {
                        style.bg(self.theme.soft()).border_color(hover_border)
                    })
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(label)),
                        )
                        .when(!anchor.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(anchor)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(!ext_tag.is_empty(), |row| {
                            row.child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(self.theme.radius_control())
                                    .bg(self.theme.soft())
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(ext_tag)),
                            )
                        })
                        .when(is_selected, |row| {
                            row.child(
                                theme::icons::check()
                                    .size(px(13.))
                                    .text_color(self.theme.status_active()),
                            )
                        }),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        if panel.is_session_resolving(&sid) {
                            return;
                        }
                        if allow_multi {
                            let entry = panel
                                .pending_card_selected
                                .entry((sid.clone(), cid.clone()))
                                .or_default();
                            if let Some(pos) =
                                entry.iter().position(|x| x == &oid)
                            {
                                entry.remove(pos);
                            } else {
                                entry.push(oid.clone());
                            }
                            cx.notify();
                        } else {
                            let root_opt = root_session_id_opt.clone();
                            panel.resolve_pending_card(
                                sid.clone(),
                                root_opt,
                                cid.clone(),
                                CardSelection::Disambiguate {
                                    object_ids: vec![oid.clone()],
                                },
                                cx,
                            );
                        }
                    },
                )),
            );
        }

        let sid_confirm = session_id.to_owned();
        let root_confirm = root_session_id.to_owned();
        let cid_confirm = card_id.to_owned();
        let sid_deny = session_id.to_owned();
        let root_deny = root_session_id.to_owned();
        let cid_deny = card_id.to_owned();
        let confirm_ids = selected_ids;
        let boundary = crate::ports::redact_trace_text(impact_boundary.trim());
        let prompt_line = crate::ports::redact_trace_text(prompt.trim());

        let card_a11y = if prompt_line.is_empty() {
            None
        } else {
            Some(format!(
                "{} · {}",
                self.t("card.disambig_title"),
                clamp_chars(&prompt_line, 28)
            ))
        };
        let focused = self.pending_card_focus.as_deref() == Some(card_id);
        self.pending_card_shell(
            ("pending-disambig-card", card_hash),
            "chat-pending-disambig-card",
            self.t("card.disambig_title"),
            card_a11y,
            source_label.map(str::to_owned),
            focused,
        )
        .when(!boundary.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(boundary)),
            )
        })
        .when(!prompt_line.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.ink().opacity(0.85))
                    .whitespace_normal()
                    .child(crate::selectable::label(prompt_line)),
            )
        })
        .child(option_list)
        .when(!options.is_empty(), |card| {
            card.child(theme::h_divider(&self.theme)).child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(self.theme.space(8.))
                    .child(
                        theme::Button::new(
                            ("disambig-deny", card_hash),
                            self.t("card.tool_deny"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .min_width(px(72.))
                        .disabled(resolving)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                if panel.is_session_resolving(&sid_deny) {
                                    return;
                                }
                                panel.resolve_pending_card(
                                    sid_deny.clone(),
                                    root_deny.clone(),
                                    cid_deny.clone(),
                                    CardSelection::DenyTool { reason: None },
                                    cx,
                                );
                            }),
                        ),
                    )
                    .when(allow_multi, |row| {
                        row.child(
                            theme::Button::new(
                                ("disambig-confirm", card_hash),
                                self.t("card.disambig_confirm"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .disabled(confirm_ids.is_empty())
                            .loading(resolving)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    if panel.is_session_resolving(&sid_confirm)
                                        || confirm_ids.is_empty()
                                    {
                                        return;
                                    }
                                    panel.resolve_pending_card(
                                        sid_confirm.clone(),
                                        root_confirm.clone(),
                                        cid_confirm.clone(),
                                        CardSelection::Disambiguate {
                                            object_ids: confirm_ids.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            ),
                        )
                    }),
            )
        })
        .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "maps 1:1 from PendingCard::ToolApproval fields plus routed owner"
    )]
    fn render_tool_approval_card(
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

    /// Quiet, honest stop-handoff summary shown when a stopped turn left
    /// modified files, verified effects, pending checks, or rollback advice.
    pub(crate) fn stop_handoff_slot(
        &self,
        _cx: &Context<'_, Self>,
    ) -> AnyElement {
        if !matches!(self.status, TurnStatus::Stopped) {
            return div().into_any_element();
        }
        let Some(session_id) = self.agent.active_session_id() else {
            return div().into_any_element();
        };
        let Some(manifest) = self.agent.session_stop_handoff(&session_id)
        else {
            return div().into_any_element();
        };
        if !stop_handoff_has_details(&manifest) {
            return div().into_any_element();
        }
        let title = self.t("card.stop_handoff_title");
        let modified_line = (!manifest.modified_files.is_empty()).then(|| {
            let names: Vec<String> = manifest
                .modified_files
                .iter()
                .map(|p| {
                    crate::ports::redact_trace_text(&crate::ports::basename(p))
                })
                .collect();
            self.tf(
                "card.stop_handoff_modified",
                &[("files", &names.join(", "))],
            )
        });
        let verified_line =
            (!manifest.verified_effects.is_empty()).then(|| {
                let items: Vec<String> = manifest
                    .verified_effects
                    .iter()
                    .map(|item| crate::ports::redact_trace_text(item))
                    .collect();
                self.tf(
                    "card.stop_handoff_verified",
                    &[("items", &items.join(", "))],
                )
            });
        let pending_line = (!manifest.pending_checks.is_empty()).then(|| {
            let items: Vec<String> = manifest
                .pending_checks
                .iter()
                .map(|item| crate::ports::redact_trace_text(item))
                .collect();
            self.tf(
                "card.stop_handoff_pending",
                &[("items", &items.join(", "))],
            )
        });
        let rollback =
            localize_rollback_hint(&manifest.rollback_hint, &|k| self.t(k));

        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("stop-handoff-card")
                    .role(gpui::Role::Status)
                    .aria_label(title.clone())
                    .flex_1()
                    .min_w_0()
                    .max_w(px(crate::STAGE_MAX_W))
                    .mx(self.theme.space(32.))
                    .mb(self.theme.space(6.))
                    .px(self.theme.space(12.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft().opacity(0.55))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(title)),
                    )
                    .when_some(modified_line, |col, text| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when_some(verified_line, |col, text| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when_some(pending_line, |col, text| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when(!rollback.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(rollback)),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn resolve_pending_card(
        &mut self,
        session_id: String,
        root_session_id: String,
        card_id: String,
        selection: CardSelection,
        cx: &mut Context<'_, Self>,
    ) {
        if self.is_session_resolving(&session_id) {
            tracing::debug!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                card_id = %card_id,
                "resolve_pending_card skipped: session resolving"
            );
            return;
        }
        let guard_key = (session_id.clone(), card_id.clone());
        if !self.resolving_cards.insert(guard_key.clone()) {
            tracing::debug!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                card_id = %card_id,
                "resolve_pending_card skipped: duplicate in-flight"
            );
            return;
        }
        let selection = match selection {
            CardSelection::ApproveTool { args_hash } => {
                let args_hash = self
                    .tool_approval_args_hash(&session_id, &card_id)
                    .unwrap_or(args_hash);
                CardSelection::ApproveTool { args_hash }
            }
            other => other,
        };
        let selection_kind = match &selection {
            CardSelection::ApproveTool { .. } => "approve_tool",
            CardSelection::DenyTool { .. } => "deny_tool",
            CardSelection::Disambiguate { .. } => "disambiguate",
        };
        tracing::info!(
            target: "flowy.studio.pending_card",
            session_id = %session_id,
            root_session_id = %root_session_id,
            card_id = %card_id,
            selection = selection_kind,
            "resolve_pending_card_start"
        );
        let agent = self.agent.clone();
        let card_id_for_job = card_id;
        let selection_kind = selection_kind.to_owned();
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let sid_for_job = session_id.clone();
            let (result, updates) = cx
                .background_executor()
                .spawn(async move {
                    let outcome = std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| {
                            agent.apply_card_action(CardAction::ResolveCard {
                                session_id: sid_for_job,
                                card_id: card_id_for_job,
                                selection,
                            })
                        }),
                    )
                    .unwrap_or(Err("notice.agent_failed"));
                    let updates = std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| agent.drain_updates()),
                    )
                    .unwrap_or_default();
                    (outcome, updates)
                })
                .await;

            // Clear the in-flight guard before processing so a later panic in
            // process/refresh cannot leave the session permanently resolving.
            let cleared = panel
                .update(cx, |panel, cx| {
                    panel.resolving_cards.remove(&guard_key);
                    cx.notify();
                })
                .is_ok();
            if !cleared {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %guard_key.0,
                    card_id = %guard_key.1,
                    "resolve_pending_card: primary clear failed; retrying"
                );
                let retried = panel
                    .update(cx, |panel, cx| {
                        panel.resolving_cards.remove(&guard_key);
                        cx.notify();
                    })
                    .is_ok();
                if !retried {
                    tracing::warn!(
                        target: "flowy.studio.pending_card",
                        session_id = %guard_key.0,
                        card_id = %guard_key.1,
                        "resolve_pending_card: resolving_cards left uncleared (panel gone)"
                    );
                    return;
                }
            }

            let _ = panel.update(cx, |panel, cx| {
                panel.process_agent_updates(updates, cx);
                match &result {
                    Ok(_) => {
                        tracing::info!(
                            target: "flowy.studio.pending_card",
                            session_id = %guard_key.0,
                            card_id = %guard_key.1,
                            selection = selection_kind,
                            "resolve_pending_card_ok"
                        );
                        panel.pending_card_selected.remove(&guard_key);
                        if panel.pending_card_focus.as_deref()
                            == Some(guard_key.1.as_str())
                        {
                            panel.pending_card_focus = None;
                        }
                        panel.refresh_chat(cx);
                        panel.refresh_board_snapshot();
                    }
                    Err(notice) => {
                        tracing::warn!(
                            target: "flowy.studio.pending_card",
                            session_id = %guard_key.0,
                            card_id = %guard_key.1,
                            selection = selection_kind,
                            notice,
                            "resolve_pending_card_err"
                        );
                        if *notice == "notice.card_not_found" {
                            panel.pending_card_selected.remove(&guard_key);
                        }
                        if panel.card_resolve_should_surface_notice(
                            &guard_key.0,
                            &root_session_id,
                        ) {
                            panel.emit_notice(Some(notice), cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn localize_rollback_hint(raw: &str, t: &dyn Fn(&str) -> String) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("card.stop_rollback_") {
        t(trimmed)
    } else {
        crate::ports::redact_trace_text(trimmed)
    }
}

pub fn stop_handoff_has_details(manifest: &StopHandoffManifest) -> bool {
    !manifest.modified_files.is_empty()
        || !manifest.verified_effects.is_empty()
        || !manifest.pending_checks.is_empty()
        || !manifest.rollback_hint.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_heartbeat_covers_all_observer_actions_and_redaction_edges() {
        let fake_t = |key: &str| format!("<{key}>");

        let with_secret = BranchHeartbeat {
            current_action:
                "curl -H 'Authorization: Bearer sk-1234567890abcdef1234567890'"
                    .into(),
            ..BranchHeartbeat::default()
        };
        let rendered =
            format_heartbeat_line_localized(&with_secret, &fake_t).unwrap();
        assert!(!rendered.contains("sk-1234567890abcdef1234567890"));
        assert!(!rendered.to_ascii_lowercase().contains("curl"));
        assert_eq!(
            rendered,
            "<chat.progress_fetching_web> \u{00b7} <chat.status_running>"
        );
        assert_eq!(
            format_heartbeat_line_localized(
                &BranchHeartbeat::default(),
                &fake_t
            ),
            None
        );

        let grep_hb = BranchHeartbeat {
            current_action: "grep: report.md".into(),
            ..BranchHeartbeat::default()
        };
        assert_eq!(
            format_heartbeat_line_localized(&grep_hb, &fake_t).as_deref(),
            Some(
                "<chat.progress_searching_workspace> \u{00b7} <chat.status_running>"
            )
        );

        let cases = [
            ("thinking", "<chat.thinking>"),
            ("reasoning", "<chat.thinking>"),
            ("saving_files", "<chat.status_saving_files>"),
            ("waiting_for_user", "<chat.status_waiting_for_user>"),
            ("stopping", "<chat.status_stopping>"),
        ];
        for (raw, expected) in cases {
            let hb = BranchHeartbeat {
                current_action: raw.into(),
                next_check_hint: Some("raw english hint".into()),
                awaiting_evidence: true,
                ..BranchHeartbeat::default()
            };
            assert_eq!(
                localize_heartbeat_action(&hb, &fake_t).as_deref(),
                Some(expected),
                "observer action {raw:?} should localize"
            );
            assert_eq!(
                format_heartbeat_line_localized(&hb, &fake_t).as_deref(),
                Some(expected),
                "localized line should not leak raw English next_check_hint"
            );
        }

        let evaluating = BranchHeartbeat {
            last_completed: Some("powershell (error)".into()),
            current_action: "evaluating tool evidence".into(),
            next_check_hint: Some("awaiting next model step".into()),
            ..BranchHeartbeat::default()
        };
        assert_eq!(
            localize_heartbeat_action(&evaluating, &fake_t).as_deref(),
            Some("<chat.progress_running_task> \u{00b7} <chat.status_running>")
        );
        // Should not duplicate `last_completed` when evaluating tool evidence,
        // nor expose raw `powershell`.
        assert_eq!(
            format_heartbeat_line_localized(&evaluating, &fake_t).as_deref(),
            Some("<chat.progress_running_task> \u{00b7} <chat.status_running>")
        );

        let evaluating_blank = BranchHeartbeat {
            last_completed: Some("   ".into()),
            current_action: "evaluating tool evidence".into(),
            ..BranchHeartbeat::default()
        };
        assert_eq!(
            localize_heartbeat_action(&evaluating_blank, &fake_t).as_deref(),
            Some("<chat.status_running>")
        );

        let waiting_with_last = BranchHeartbeat {
            last_completed: Some("已读取报价表".into()),
            current_action: String::new(),
            awaiting_evidence: true,
            ..BranchHeartbeat::default()
        };
        assert_eq!(
            format_heartbeat_line_localized(&waiting_with_last, &fake_t)
                .as_deref(),
            Some("已读取报价表 \u{00b7} <card.heartbeat_waiting>")
        );
    }

    #[test]
    fn stop_handoff_visibility_and_rollback_localization_work() {
        assert!(!stop_handoff_has_details(&StopHandoffManifest::default()));
        let verified_only = StopHandoffManifest {
            verified_effects: vec!["verify_deck (deck.pptx)".into()],
            ..StopHandoffManifest::default()
        };
        assert!(stop_handoff_has_details(&verified_only));
        assert_eq!(
            localize_rollback_hint("card.stop_rollback_none", &|k| format!(
                "<{k}>"
            )),
            "<card.stop_rollback_none>"
        );
        assert_eq!(
            localize_rollback_hint("legacy hint", &|k| format!("<{k}>")),
            "legacy hint"
        );
    }

    #[gpui::test]
    fn stopping_and_waiting_statuses_localize_and_cards_render(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "flowy-studio-pending-card-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let (panel, cx) = cx.add_window_view(|window, cx| {
            let ui = theme::UiContext::new(
                theme::ThemeOptions::default(),
                false,
                cx,
            );
            StudioPanel::new(
                crate::StudioConfig {
                    product: "Flowy",
                    i18n: flowy_i18n::I18n::embedded("Flowy"),
                    model: flowy_agent::Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root: root.clone(),
                    drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                    llm: flowy_agent::LlmConfig::default(),
                },
                ui,
                window,
                cx,
            )
        });
        cx.read_entity(&panel, |panel, _| {
            assert_eq!(
                panel.working_label(&TurnStatus::Stopping),
                panel.t("chat.status_stopping")
            );
            assert_eq!(
                panel.working_label(&TurnStatus::WaitingForUser),
                panel.t("chat.status_waiting_for_user")
            );
        });
        struct CardPreview {
            panel: gpui::Entity<StudioPanel>,
        }
        impl gpui::Render for CardPreview {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                cx: &mut gpui::Context<'_, Self>,
            ) -> impl IntoElement {
                let disambig = self.panel.update(cx, |panel, cx| {
                    panel.render_disambiguation_card(
                        "s-test",
                        "s-test",
                        None,
                        "card-disambig",
                        "把刚才那份的报价改成 32 万元",
                        "我只改你选的那份，其余保持 30 万元",
                        &[
                            DisambiguationOption {
                                object_id: "obj-1".into(),
                                label: "青禾项目报价汇报.pptx".into(),
                                anchor_summary: "首页日期 2026-11-30".into(),
                                extension: "pptx".into(),
                            },
                            DisambiguationOption {
                                object_id: "obj-2".into(),
                                label: "青禾项目内部讨论稿.pptx".into(),
                                anchor_summary: "首页日期 2026-12-02".into(),
                                extension: "pptx".into(),
                            },
                        ],
                        true,
                        cx,
                    )
                });
                let empty_disambig = self.panel.update(cx, |panel, cx| {
                    panel.render_disambiguation_card(
                        "s-test",
                        "s-test",
                        None,
                        "card-disambig-empty",
                        "empty options guard",
                        "",
                        &[],
                        false,
                        cx,
                    )
                });
                let multiline_preview = (0..18)
                    .map(|i| format!("echo step_{i} ./dist/asset_{i}.txt"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let approval = self.panel.update(cx, |panel, cx| {
                    panel.render_tool_approval_card(
                        "s-test",
                        "s-test",
                        None,
                        "card-tool",
                        "powershell",
                        "workspace/build",
                        "abc123",
                        "将修改工作区文件",
                        &multiline_preview,
                        cx,
                    )
                });
                let routed: Vec<flowy_agent::RoutedPendingCard> = (0..4)
                    .map(|i| flowy_agent::RoutedPendingCard {
                        root_session_id: "s-test".into(),
                        owner_session_id: "s-test".into(),
                        owner_role: flowy_agent::SessionRole::Standard,
                        card: PendingCard::ToolApproval {
                            card_id: format!("stack-card-{i}"),
                            tool_name: "powershell".into(),
                            command_preview: multiline_preview.clone(),
                            args_hash: format!("hash-{i}"),
                            risk_reason: "修改工作区构建产物".into(),
                            target_summary: "workspace/build".into(),
                            created_at_ms: 1_760_000_000_000 + i,
                        },
                    })
                    .collect();
                let cards_stack = self.panel.update(cx, |panel, cx| {
                    panel.render_pending_cards_stack("s-test", routed, cx)
                });
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(disambig)
                    .child(empty_disambig)
                    .child(approval)
                    .child(cards_stack)
            }
        }
        let panel_clone = panel.clone();
        let (_preview, preview_cx) =
            cx.add_window_view(|_, _| CardPreview { panel: panel_clone });
        preview_cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            preview_cx
                .debug_bounds("chat-pending-disambig-card")
                .is_some(),
            "disambiguation card must paint"
        );
        assert!(
            preview_cx
                .debug_bounds("chat-pending-tool-approval-card")
                .is_some(),
            "tool approval card must paint"
        );
        let cmd_bounds = preview_cx
            .debug_bounds("tool-approval-preview")
            .expect("tool-approval-preview bounds");
        assert!(
            (cmd_bounds.size.height - px(140.)).abs() < px(1.)
                && cmd_bounds.size.width > px(100.),
            "multiline command preview ScrollArea must cap at 140px; got {:?}",
            cmd_bounds.size
        );
        let stack_bounds = preview_cx
            .debug_bounds("pending-cards-stack")
            .expect("pending-cards-stack bounds");
        assert!(
            (stack_bounds.size.height - px(320.)).abs() < px(1.)
                && stack_bounds.size.width > px(200.),
            "pending-cards-stack ScrollArea must cap at 320px; got {:?}",
            stack_bounds.size
        );
        drop(panel);
        let _ = std::fs::remove_dir_all(&root);
    }
}
