//! Persistent interactive decision cards (`PendingCard::Disambiguation`,
//! `PendingCard::ToolApproval`, and `PendingCard::ScopeConfirm`) and honest
//! stop-handoff summary rendered above the composer.
//!
//! All state mutations go strictly through `AgentHandle::apply_card_action`
//! (`CardAction::ResolveCard`); this module never touches kernel storage.

mod approval_card;
mod attention_banners;
mod disambiguation_card;
mod handoff;
mod scope_confirm_card;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub use flowy_studio_ports::sanitize::localize_heartbeat_action;
pub use flowy_studio_ports::sanitize::{
    format_heartbeat_line_localized, public_tool_stage_key,
    sanitize_public_error_summary, sanitize_public_progress_segment,
};
pub use handoff::StopHandoffView;
pub use handoff::stop_handoff_has_details;
pub use scope_confirm_card::{ScopeConfirmCallback, ScopeConfirmCard};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use flowy_agent::{
    AgentHandle, AttentionItem, AttentionKind, CardSelection, PendingCard,
    RoutedPendingCard, SessionRole,
};
use flowy_i18n::I18n;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, FocusHandle, FontWeight, IntoElement, ScrollHandle,
    Stateful, Window, div, prelude::*, px,
};

/// User actions emitted by interactive controls inside [`PendingCardsSlotView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingCardAction {
    /// Toggle an option on a multi-select `PendingCard::Disambiguation`.
    ToggleDisambigOption {
        session_id: String,
        card_id: String,
        object_id: String,
    },
    /// Resolve a pending decision card via `CardAction::ResolveCard`.
    ResolveCard {
        session_id: String,
        root_session_id: String,
        card_id: String,
        selection: CardSelection,
    },
    /// Open the right-hand work inspector for a session.
    OpenWorkInspector { session_id: String, title: String },
    /// Dismiss the stale attention target notice banner.
    ClearStaleAttentionNotice,
    /// Toggle inline detail expansion for a cardless attention item.
    ToggleAttentionReason { event_key: String },
    /// Dismiss a cardless attention item (`不再提醒`).
    DismissAttention {
        root_session_id: String,
        event_key: String,
    },
    /// Arm explicit composer revision targeting an owned child worker.
    BeginWorkRevision {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    /// Requeue a dead receipt via `CardAction::RetryDeadReceipt`.
    RetryDeadReceipt { receipt_id: String },
    /// Retry durable delivery for a session via `CardAction::RetryDelivery`.
    RetryDelivery {
        session_id: String,
        submission_id: Option<String>,
    },
    /// Expand or collapse the pending decision cards slot above the composer.
    SetExpanded(bool),
}

/// Callback invoked when the user activates an interactive control inside
/// [`PendingCardsSlotView`].
pub type PendingCardActionHandler =
    Arc<dyn Fn(PendingCardAction, &mut Window, &mut App) + 'static>;

/// Read-only snapshot rendered by [`PendingCardsSlotView`].
#[derive(Clone)]
pub struct PendingCardsSlotProps {
    pub routed_cards: Vec<RoutedPendingCard>,
    pub child_titles: HashMap<String, String>,
    pub stale_notice: Option<crate::StaleAttentionNotice>,
    pub cardless_attentions: Vec<AttentionItem>,
    pub selected_options: HashMap<(String, String), Vec<String>>,
    pub resolving_sessions: HashSet<String>,
    pub focused_card_id: Option<String>,
    pub focus_handles: HashMap<String, FocusHandle>,
    pub expanded_reason_keys: HashSet<String>,
    pub dismissing_attentions: HashSet<String>,
    pub scroll_handle: ScrollHandle,
    pub collapsed: bool,
    pub i18n: I18n,
}

impl PendingCardsSlotProps {
    fn is_session_resolving(&self, session_id: &str) -> bool {
        self.resolving_sessions.contains(session_id)
    }
}

/// Declarative slot rendering stale target notice, persisted pending decision
/// cards (scrolled & focus-tracked), and cardless attention banners above the
/// composer.
#[derive(IntoElement)]
pub struct PendingCardsSlotView {
    pub props: PendingCardsSlotProps,
    pub on_action: PendingCardActionHandler,
}

impl PendingCardsSlotView {
    #[must_use]
    pub const fn new(
        props: PendingCardsSlotProps,
        on_action: PendingCardActionHandler,
    ) -> Self {
        Self { props, on_action }
    }
}

impl RenderOnce for PendingCardsSlotView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cardless_attns: Vec<&AttentionItem> = self
            .props
            .cardless_attentions
            .iter()
            .filter(|item| item.kind != AttentionKind::PendingCard)
            .collect();
        if self.props.stale_notice.is_none()
            && self.props.routed_cards.is_empty()
            && cardless_attns.is_empty()
        {
            return div().into_any_element();
        }
        let theme = cx.theme();
        let mut slot =
            div().w_full().flex().flex_col().items_center().gap(px(6.));
        if let Some(stale) = self.props.stale_notice.as_ref() {
            slot =
                slot.child(attention_banners::render_stale_attention_banner(
                    stale,
                    &self.props.i18n,
                    theme,
                    &self.on_action,
                ));
        }
        if !self.props.routed_cards.is_empty() {
            if self.props.collapsed {
                slot = slot.child(render_pending_cards_collapsed_capsule(
                    &self.props,
                    theme,
                    &self.on_action,
                ));
            } else {
                let on_collapse = Arc::clone(&self.on_action);
                let collapse_label = self.props.i18n.t("card.collapse_action");
                let count_str = self.props.routed_cards.len().to_string();
                let header_label = self.props.i18n.tf(
                    "card.collapsed_summary",
                    &[("count", count_str.as_str())],
                );
                slot = slot
                    .child(
                        div().w_full().flex().justify_center().child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .max_w(px(crate::STAGE_MAX_W))
                                .px(theme.space(32.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(theme.caption_size())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.status_attention())
                                        .child(header_label),
                                )
                                .child(
                                    theme::interactive(
                                        "pending-cards-collapse-btn",
                                        collapse_label.clone(),
                                        &theme,
                                    )
                                    .debug_selector(|| {
                                        "pending-cards-collapse-btn".to_owned()
                                    })
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(theme.radius_control())
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(theme.hover_bg()))
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .child(collapse_label)
                                    .on_click(move |_, window, cx| {
                                        on_collapse(
                                            PendingCardAction::SetExpanded(
                                                false,
                                            ),
                                            window,
                                            cx,
                                        );
                                    }),
                                ),
                        ),
                    )
                    .child(render_pending_cards_stack(
                        &self.props,
                        theme,
                        &self.on_action,
                    ));
            }
        }
        if !cardless_attns.is_empty() {
            slot = slot.child(
                attention_banners::render_cardless_attentions_banner(
                    &cardless_attns,
                    &self.props,
                    theme,
                    &self.on_action,
                ),
            );
        }
        slot.into_any_element()
    }
}

/// Looks up the current persisted `args_hash` for a `PendingCard::ToolApproval`
/// so approval submissions always target the live card payload.
pub fn tool_approval_args_hash(
    agent: &AgentHandle,
    session_id: &str,
    card_id: &str,
) -> Option<String> {
    agent
        .session_pending_cards(session_id)
        .into_iter()
        .find(|card| card.card_id() == card_id)
        .and_then(|card| match card {
            PendingCard::ToolApproval { args_hash, .. } => {
                (!args_hash.is_empty()).then_some(args_hash)
            }
            PendingCard::Disambiguation { .. }
            | PendingCard::ScopeConfirm { .. } => None,
        })
}

/// Looks up the current persisted `ticket_id` for a `PendingCard::ScopeConfirm`
/// so scope-confirmation submissions fail fast if the card vanished or changed.
fn scope_confirm_ticket_id(
    agent: &AgentHandle,
    session_id: &str,
    card_id: &str,
) -> Option<String> {
    agent
        .session_pending_cards(session_id)
        .into_iter()
        .find(|card| card.card_id() == card_id)
        .and_then(|card| match card {
            PendingCard::ScopeConfirm { ticket_id, .. } => {
                (!ticket_id.is_empty()).then_some(ticket_id)
            }
            PendingCard::Disambiguation { .. }
            | PendingCard::ToolApproval { .. } => None,
        })
}

/// Whether a card-resolution error notice should surface on the currently open
/// conversation (matches owner, root, or active root of owner).
pub fn card_resolve_should_surface_notice(
    agent: &AgentHandle,
    owner_session_id: &str,
    root_session_id: &str,
) -> bool {
    let active = agent.active_session_id();
    let Some(active) = active.as_deref() else {
        return true;
    };
    active == owner_session_id
        || active == root_session_id
        || agent.root_session_id(owner_session_id).as_str() == active
}

/// Deterministic 64-bit FNV-1a hash so element IDs derive from stable
/// `(session_id, card_id, subkey)` tuples instead of positional list indices.
pub fn stable_card_hash(parts: &[&str]) -> u64 {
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

fn pending_card_shell(
    theme: theme::ResolvedTheme,
    id: (&'static str, u64),
    debug_sel: &'static str,
    title: String,
    a11y_title: Option<String>,
    badge: Option<String>,
    focused: bool,
) -> Stateful<gpui::Div> {
    let icon = theme::icons::circle_alert()
        .size(px(14.))
        .text_color(theme.status_attention())
        .into_any_element();
    let trailing = badge.map(|tag| {
        div()
            .px(px(6.))
            .py(px(1.))
            .rounded(theme.radius_control())
            .bg(theme.soft())
            .text_size(theme.caption_size())
            .text_color(theme.muted())
            .child(crate::selectable::label(tag))
            .into_any_element()
    });
    pending_card_shell_with_header(
        theme, id, debug_sel, icon, title, a11y_title, trailing, focused,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "pending card shell keeps explicit header slots without extra wrapper struct"
)]
fn pending_card_shell_with_header(
    theme: theme::ResolvedTheme,
    id: (&'static str, u64),
    debug_sel: &'static str,
    icon: AnyElement,
    title: String,
    a11y_title: Option<String>,
    trailing: Option<AnyElement>,
    focused: bool,
) -> Stateful<gpui::Div> {
    let header_title = div()
        .flex()
        .items_center()
        .gap(theme.space(6.))
        .child(icon)
        .child(
            div()
                .text_size(theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .child(crate::selectable::label(title.clone())),
        );
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(8.))
        .child(header_title)
        .when_some(trailing, gpui::ParentElement::child);
    div()
        .id(id)
        .debug_selector(move || debug_sel.to_owned())
        .role(gpui::Role::Alert)
        .aria_label(a11y_title.unwrap_or(title))
        .w_full()
        .rounded(theme.radius_card())
        .when(focused, |el| {
            el.border_2()
                .border_color(theme.status_attention())
                .bg(theme.status_attention_bg())
        })
        .when(!focused, |el| {
            el.border_1()
                .border_color(theme.status_attention().opacity(0.45))
                .bg(theme.card())
        })
        .shadow_xs()
        .p(theme.space(12.))
        .flex()
        .flex_col()
        .gap(theme.space(8.))
        .child(header)
}

fn render_pending_cards_collapsed_capsule(
    props: &PendingCardsSlotProps,
    theme: theme::ResolvedTheme,
    on_action: &PendingCardActionHandler,
) -> AnyElement {
    let count_str = props.routed_cards.len().to_string();
    let label = props
        .i18n
        .tf("card.collapsed_summary", &[("count", count_str.as_str())]);
    let expand_label = props.i18n.t("card.expand_action");
    let first_hint =
        props.routed_cards.first().map(|routed| match &routed.card {
            PendingCard::Disambiguation { prompt, .. } => {
                clamp_chars(prompt, 48)
            }
            PendingCard::ToolApproval {
                tool_name,
                target_summary,
                ..
            } => {
                if target_summary.trim().is_empty() {
                    tool_name.clone()
                } else {
                    clamp_chars(target_summary, 48)
                }
            }
            PendingCard::ScopeConfirm { summary, .. } => {
                clamp_chars(summary, 48)
            }
        });
    let on_expand = Arc::clone(on_action);
    let a11y = format!("{label} · {expand_label}");
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(theme.space(32.))
        .child(
            theme::interactive("pending-cards-collapsed-capsule", a11y, &theme)
                .debug_selector(|| "pending-cards-collapsed-capsule".to_owned())
                .flex_1()
                .min_w_0()
                .max_w(px(crate::STAGE_MAX_W))
                .px(theme.space(12.))
                .py(px(7.))
                .rounded(theme.radius_card())
                .border_1()
                .border_color(theme.status_attention().opacity(0.45))
                .bg(theme.status_attention_bg())
                .cursor_pointer()
                .hover(move |s| {
                    s.border_color(theme.status_attention().opacity(0.75))
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(theme.space(8.))
                        .child(
                            theme::icons::circle_alert()
                                .flex_none()
                                .size(px(14.))
                                .text_color(theme.status_attention()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme.caption_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.status_attention())
                                .child(label),
                        )
                        .when_some(first_hint, |row, hint| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(theme.caption_size())
                                    .text_color(theme.ink())
                                    .child(hint),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.status_attention())
                        .child(expand_label)
                        .child(
                            theme::icons::chevron_down()
                                .size(px(12.))
                                .text_color(theme.status_attention()),
                        ),
                )
                .on_click(move |_, window, cx| {
                    on_expand(PendingCardAction::SetExpanded(true), window, cx);
                }),
        )
        .into_any_element()
}

fn render_pending_cards_stack(
    props: &PendingCardsSlotProps,
    theme: theme::ResolvedTheme,
    on_action: &PendingCardActionHandler,
) -> AnyElement {
    let pad_x = theme.space(32.);
    let pad_b = theme.space(8.);
    let gap = theme.space(8.);
    let mut stack = theme::scroll_area("pending-cards-stack", &theme)
        .track_scroll(&props.scroll_handle)
        .a11y_label(props.i18n.t("a11y.scroll_pending_cards"))
        .debug_selector(|| "pending-cards-stack".to_owned())
        .flex_1()
        .min_w_0()
        .max_w(px(crate::STAGE_MAX_W))
        .max_h_viewport(px(320.))
        .scrollbar_inset(px(6.))
        .viewport_style(move |s| {
            s.px(pad_x).pb(pad_b).flex().flex_col().gap(gap)
        });
    for routed in &props.routed_cards {
        let owner_id = routed.owner_session_id.as_str();
        let root_id = routed.root_session_id.as_str();
        let cid = routed.card.card_id().to_owned();
        let slot_hash = stable_card_hash(&[owner_id, &cid, "slot"]);
        let slot_sel = format!("pending-card-slot-{cid}");
        let focus_handle = props.focus_handles.get(&cid).cloned();
        let source_label =
            (routed.owner_role == SessionRole::Worker).then(|| {
                let raw_title = props
                    .child_titles
                    .get(owner_id)
                    .filter(|t| {
                        !t.trim().is_empty() && !t.trim().starts_with("w-")
                    })
                    .map_or_else(
                        || props.i18n.t("chat.bg_task_fallback"),
                        |t| crate::ports::redact_trace_text(t),
                    );
                props.i18n.tf("card.from_work", &[("title", &raw_title)])
            });
        let card_el = match &routed.card {
            PendingCard::Disambiguation {
                card_id,
                prompt,
                impact_boundary,
                options,
                allow_multi,
                ..
            } => disambiguation_card::render_disambiguation_card(
                disambiguation_card::DisambiguationCardInput {
                    session_id: owner_id,
                    root_session_id: root_id,
                    source_label: source_label.as_deref(),
                    card_id,
                    prompt,
                    impact_boundary,
                    options,
                    allow_multi: *allow_multi,
                },
                props,
                theme,
                on_action,
            ),
            PendingCard::ToolApproval {
                card_id,
                tool_name,
                target_summary,
                args_hash,
                risk_reason,
                command_preview,
                ..
            } => approval_card::render_tool_approval_card(
                approval_card::ToolApprovalCardInput {
                    session_id: owner_id,
                    root_session_id: root_id,
                    source_label: source_label.as_deref(),
                    card_id,
                    tool_name,
                    target_summary,
                    args_hash,
                    risk_reason,
                    command_preview,
                },
                props,
                theme,
                on_action,
            ),
            PendingCard::ScopeConfirm {
                card_id,
                ticket_id,
                task_id,
                root_dir,
                summary,
                reversibility,
                targets,
                is_frozen_inventory,
                ..
            } => {
                let ui_targets = targets
                    .iter()
                    .map(|t| {
                        flowy_studio_ports::ScopeConfirmTarget::new(
                            &t.relative_path,
                            t.byte_size,
                            t.exists_on_disk,
                        )
                    })
                    .collect();
                let projection = flowy_studio_ports::ScopeConfirmProjection::new(
                    ticket_id,
                    task_id,
                    root_dir,
                    summary,
                    flowy_studio_ports::ScopeReversibilityBadge::from_reversibility(
                        *reversibility,
                    ),
                    ui_targets,
                    *is_frozen_inventory,
                );
                let owner_confirm = owner_id.to_owned();
                let root_confirm = root_id.to_owned();
                let card_confirm = card_id.clone();
                let action_confirm = Arc::clone(on_action);
                let owner_cancel = owner_id.to_owned();
                let root_cancel = root_id.to_owned();
                let card_cancel = card_id.clone();
                let action_cancel = Arc::clone(on_action);
                let focused =
                    props.focused_card_id.as_deref() == Some(card_id.as_str());
                let mut card_view =
                    ScopeConfirmCard::new(projection, props.i18n.clone())
                        .disabled(props.is_session_resolving(owner_id))
                        .focused(focused)
                        .theme(theme);
                if let Some(src) = source_label.as_deref() {
                    card_view = card_view.source_label(src);
                }
                card_view
                    .on_confirm(std::rc::Rc::new(move |tid, _, window, cx| {
                        action_confirm(
                            PendingCardAction::ResolveCard {
                                session_id: owner_confirm.clone(),
                                root_session_id: root_confirm.clone(),
                                card_id: card_confirm.clone(),
                                selection: CardSelection::ApproveScope {
                                    ticket_id: tid.to_owned(),
                                },
                            },
                            window,
                            cx,
                        );
                    }))
                    .on_cancel(std::rc::Rc::new(move |tid, _, window, cx| {
                        action_cancel(
                            PendingCardAction::ResolveCard {
                                session_id: owner_cancel.clone(),
                                root_session_id: root_cancel.clone(),
                                card_id: card_cancel.clone(),
                                selection: CardSelection::DenyScope {
                                    ticket_id: tid.to_owned(),
                                    reason: None,
                                },
                            },
                            window,
                            cx,
                        );
                    }))
                    .into_any_element()
            }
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

/// Verifies every decision-card selection (`Disambiguate`, `ApproveTool`,
/// `DenyTool`, `ApproveScope`, `DenyScope`) against live kernel card presence,
/// owner/root identity, `NeedsVerification` lockout, and card payload before
/// dispatching, failing fast if the card vanished, drifted, or is blocked.
pub fn prepare_card_selection(
    agent: &AgentHandle,
    session_id: &str,
    root_session_id: &str,
    card_id: &str,
    selection: CardSelection,
) -> Result<CardSelection, &'static str> {
    let is_owner_nv = agent
        .session_all_attention_items(root_session_id)
        .into_iter()
        .any(|(item, _dismissed)| {
            item.owner_session_id == session_id
                && item.kind == AttentionKind::NeedsVerification
        })
        || agent.child_works(root_session_id).into_iter().any(|work| {
            work.work_id == session_id
                && work.state == flowy_agent::ChildWorkState::NeedsVerification
        });
    if is_owner_nv {
        return Err("notice.retry_needs_verification");
    }
    let live_card = agent
        .root_pending_cards(root_session_id)
        .into_iter()
        .find(|routed| {
            routed.owner_session_id == session_id
                && routed.card.card_id() == card_id
        })
        .map(|routed| routed.card)
        .or_else(|| {
            agent
                .session_pending_cards(session_id)
                .into_iter()
                .find(|card| card.card_id() == card_id)
        });

    match selection {
        CardSelection::Disambiguate { object_ids } => {
            let Some(PendingCard::Disambiguation {
                options,
                allow_multi,
                ..
            }) = live_card
            else {
                return Err("notice.card_not_found");
            };
            if object_ids.is_empty() || (!allow_multi && object_ids.len() > 1) {
                return Err("notice.card_selection_invalid");
            }
            if !object_ids
                .iter()
                .all(|id| options.iter().any(|opt| opt.object_id == *id))
            {
                return Err("notice.card_selection_invalid");
            }
            Ok(CardSelection::Disambiguate { object_ids })
        }
        CardSelection::ApproveTool { args_hash } => {
            let Some(live_hash) = live_card
                .and_then(|card| match card {
                    PendingCard::ToolApproval { args_hash, .. }
                        if !args_hash.is_empty() =>
                    {
                        Some(args_hash)
                    }
                    _ => None,
                })
                .or_else(|| {
                    tool_approval_args_hash(agent, session_id, card_id)
                })
            else {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %session_id,
                    root_session_id = %root_session_id,
                    card_id = %card_id,
                    "tool_approval_approve: no pending approval card"
                );
                return Err("notice.card_not_found");
            };
            if !args_hash.is_empty() && args_hash != live_hash {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %session_id,
                    root_session_id = %root_session_id,
                    card_id = %card_id,
                    "tool_approval_approve: args_hash mismatch"
                );
                return Err("notice.card_selection_invalid");
            }
            tracing::info!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                root_session_id = %root_session_id,
                card_id = %card_id,
                "tool_approval_approve_click"
            );
            Ok(CardSelection::ApproveTool {
                args_hash: live_hash,
            })
        }
        CardSelection::DenyTool { reason } => {
            if !matches!(live_card, Some(PendingCard::ToolApproval { .. })) {
                return Err("notice.card_not_found");
            }
            Ok(CardSelection::DenyTool { reason })
        }
        CardSelection::ApproveScope { ticket_id } => {
            let Some(live_ticket) =
                scope_confirm_ticket_id(agent, session_id, card_id)
            else {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %session_id,
                    root_session_id = %root_session_id,
                    card_id = %card_id,
                    "scope_confirm_approve: no pending scope card"
                );
                return Err("notice.card_not_found");
            };
            if ticket_id.is_empty() || ticket_id != live_ticket {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %session_id,
                    root_session_id = %root_session_id,
                    card_id = %card_id,
                    "scope_confirm_approve: ticket mismatch"
                );
                return Err("notice.card_selection_invalid");
            }
            tracing::info!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                root_session_id = %root_session_id,
                card_id = %card_id,
                "scope_confirm_approve_click"
            );
            Ok(CardSelection::ApproveScope { ticket_id })
        }
        CardSelection::DenyScope { ticket_id, reason } => {
            let Some(live_ticket) =
                scope_confirm_ticket_id(agent, session_id, card_id)
            else {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %session_id,
                    root_session_id = %root_session_id,
                    card_id = %card_id,
                    "scope_confirm_deny: no pending scope card"
                );
                return Err("notice.card_not_found");
            };
            if ticket_id.is_empty() || ticket_id != live_ticket {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %session_id,
                    root_session_id = %root_session_id,
                    card_id = %card_id,
                    "scope_confirm_deny: ticket mismatch"
                );
                return Err("notice.card_selection_invalid");
            }
            tracing::info!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                root_session_id = %root_session_id,
                card_id = %card_id,
                "scope_confirm_deny_click"
            );
            Ok(CardSelection::DenyScope { ticket_id, reason })
        }
    }
}

/// Collects `(routed_cards, child_titles, stale_notice, cardless_attentions)`
/// for the active conversation, returning `None` when nothing should render.
#[expect(
    clippy::type_complexity,
    reason = "collects the four pending-card slot inputs as a single snapshot tuple"
)]
pub fn collect_pending_slot_items(
    agent: &AgentHandle,
    session_id: &str,
    stale_attention_notice: Option<&crate::StaleAttentionNotice>,
    active_attentions: &[AttentionItem],
) -> Option<(
    Vec<RoutedPendingCard>,
    HashMap<String, String>,
    Option<crate::StaleAttentionNotice>,
    Vec<AttentionItem>,
)> {
    let routed_cards = agent.root_pending_cards(session_id);
    let stale_notice = stale_attention_notice
        .filter(|n| n.root_session_id == session_id)
        .cloned();
    let cardless_attentions: Vec<AttentionItem> = active_attentions
        .iter()
        .filter(|item| item.kind != AttentionKind::PendingCard)
        .cloned()
        .collect();
    if stale_notice.is_none()
        && routed_cards.is_empty()
        && cardless_attentions.is_empty()
    {
        return None;
    }
    let child_titles = if agent.session_role(session_id) == SessionRole::Router
    {
        agent
            .child_works(session_id)
            .into_iter()
            .map(|w| (w.work_id, w.title))
            .collect()
    } else {
        HashMap::new()
    };
    Some((
        routed_cards,
        child_titles,
        stale_notice,
        cardless_attentions,
    ))
}
