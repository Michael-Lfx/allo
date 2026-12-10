//! Persistent interactive decision cards (`PendingCard::Disambiguation` and
//! `PendingCard::ToolApproval`) and honest stop-handoff summary rendered above
//! the composer.
//!
//! All state mutations go strictly through `AgentHandle::apply_card_action`
//! (`CardAction::ResolveCard`); this module never touches kernel storage.
#![allow(clippy::redundant_pub_crate)]

mod approval_card;
mod attention_banners;
mod disambiguation_card;
mod handoff;
mod scope_confirm_card;
#[cfg(test)]
mod tests;

pub use flowy_studio_ports::sanitize::{
    format_heartbeat_line_localized, localize_heartbeat_action,
    public_tool_stage_key, sanitize_public_error_summary,
    sanitize_public_progress_segment,
};
pub(crate) use handoff::StopHandoffView;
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
pub(crate) enum PendingCardAction {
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
    /// Confirm a pending write-before-execution scope confirmation ticket.
    ConfirmScope { ticket_id: String, task_id: String },
    /// Cancel a pending write-before-execution scope confirmation ticket.
    CancelScope { ticket_id: String, task_id: String },
}

/// Callback invoked when the user activates an interactive control inside
/// [`PendingCardsSlotView`].
pub(crate) type PendingCardActionHandler =
    Arc<dyn Fn(PendingCardAction, &mut Window, &mut App) + 'static>;

/// Read-only snapshot rendered by [`PendingCardsSlotView`].
#[derive(Clone)]
pub(crate) struct PendingCardsSlotProps {
    pub(crate) routed_cards: Vec<RoutedPendingCard>,
    pub(crate) child_titles: HashMap<String, String>,
    pub(crate) stale_notice: Option<crate::StaleAttentionNotice>,
    pub(crate) cardless_attentions: Vec<AttentionItem>,
    pub(crate) selected_options: HashMap<(String, String), Vec<String>>,
    pub(crate) resolving_sessions: HashSet<String>,
    pub(crate) focused_card_id: Option<String>,
    pub(crate) focus_handles: HashMap<String, FocusHandle>,
    pub(crate) expanded_reason_keys: HashSet<String>,
    pub(crate) dismissing_attentions: HashSet<String>,
    pub(crate) scroll_handle: ScrollHandle,
    pub(crate) scope_confirm:
        Option<flowy_studio_ports::ScopeConfirmProjection>,
    pub(crate) i18n: I18n,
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
pub(crate) struct PendingCardsSlotView {
    pub(crate) props: PendingCardsSlotProps,
    pub(crate) on_action: PendingCardActionHandler,
}

impl PendingCardsSlotView {
    #[must_use]
    pub(crate) const fn new(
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
            && self.props.scope_confirm.is_none()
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
        if let Some(scope_confirm) = self.props.scope_confirm.clone() {
            let on_confirm = Arc::clone(&self.on_action);
            let on_cancel = Arc::clone(&self.on_action);
            slot = slot.child(
                div()
                    .w_full()
                    .px(theme.space(32.))
                    .flex()
                    .justify_center()
                    .child(
                        ScopeConfirmCard::new(
                            scope_confirm,
                            self.props.i18n.clone(),
                        )
                        .theme(theme)
                        .on_confirm(std::rc::Rc::new(
                            move |ticket_id, task_id, window, cx| {
                                on_confirm(
                                    PendingCardAction::ConfirmScope {
                                        ticket_id: ticket_id.to_owned(),
                                        task_id: task_id.to_owned(),
                                    },
                                    window,
                                    cx,
                                );
                            },
                        ))
                        .on_cancel(std::rc::Rc::new(
                            move |ticket_id, task_id, window, cx| {
                                on_cancel(
                                    PendingCardAction::CancelScope {
                                        ticket_id: ticket_id.to_owned(),
                                        task_id: task_id.to_owned(),
                                    },
                                    window,
                                    cx,
                                );
                            },
                        )),
                    ),
            );
        }
        if !self.props.routed_cards.is_empty() {
            slot = slot.child(render_pending_cards_stack(
                &self.props,
                theme,
                &self.on_action,
            ));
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
pub(crate) fn tool_approval_args_hash(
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
            PendingCard::Disambiguation { .. } => None,
        })
}

/// Whether a card-resolution error notice should surface on the currently open
/// conversation (matches owner, root, or active root of owner).
pub(crate) fn card_resolve_should_surface_notice(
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

fn pending_card_shell(
    theme: theme::ResolvedTheme,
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
        .gap(theme.space(6.))
        .child(
            theme::icons::circle_alert()
                .size(px(14.))
                .text_color(theme.status_attention()),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.ink())
                .child(crate::selectable::label(title.clone())),
        );
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(8.))
        .child(header_title)
        .when_some(badge, |row, tag| {
            row.child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(theme.radius_control())
                    .bg(theme.soft())
                    .text_xs()
                    .text_color(theme.muted())
                    .child(crate::selectable::label(tag)),
            )
        });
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

/// Refreshes `CardSelection::ApproveTool`'s `args_hash` from the live kernel
/// pending card right before dispatching, returning `Err("notice.card_not_found")`
/// if the approval card vanished.
pub(crate) fn prepare_card_selection(
    agent: &AgentHandle,
    session_id: &str,
    root_session_id: &str,
    card_id: &str,
    selection: CardSelection,
) -> Result<CardSelection, &'static str> {
    let CardSelection::ApproveTool { args_hash } = selection else {
        return Ok(selection);
    };
    let live_hash = tool_approval_args_hash(agent, session_id, card_id)
        .unwrap_or(args_hash);
    if live_hash.is_empty() {
        tracing::warn!(
            target: "flowy.studio.pending_card",
            session_id = %session_id,
            root_session_id = %root_session_id,
            card_id = %card_id,
            "tool_approval_approve: no pending approval card"
        );
        return Err("notice.card_not_found");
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

/// Collects `(routed_cards, child_titles, stale_notice, cardless_attentions)`
/// for the active conversation, returning `None` when nothing should render.
#[allow(clippy::type_complexity)]
pub(crate) fn collect_pending_slot_items(
    agent: &AgentHandle,
    session_id: &str,
    stale_attention_notice: Option<&crate::StaleAttentionNotice>,
    active_attentions: &[AttentionItem],
    has_scope_confirm: bool,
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
        && !has_scope_confirm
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
