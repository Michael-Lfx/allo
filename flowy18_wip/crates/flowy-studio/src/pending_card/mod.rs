//! Persistent interactive decision cards (`PendingCard::Disambiguation` and
//! `PendingCard::ToolApproval`) and honest stop-handoff summary rendered above
//! the composer.
//!
//! All state mutations go strictly through `AgentHandle::apply_card_action`
//! (`CardAction::ResolveCard`); this module never touches kernel storage.

mod approval_card;
mod attention_banners;
mod disambiguation_card;
mod handoff;
#[cfg(test)]
mod tests;

pub use flowy_studio_ports::sanitize::{
    format_heartbeat_line_localized, localize_heartbeat_action,
    public_tool_stage_key, sanitize_public_error_summary,
    sanitize_public_progress_segment,
};
pub use handoff::stop_handoff_has_details;

use flowy_agent::{
    AttentionItem, AttentionKind, CardAction, CardSelection, PendingCard,
};
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, Stateful, div, prelude::*, px};

use crate::panel::StudioPanel;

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
                        panel.refresh_board_snapshot(cx);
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
