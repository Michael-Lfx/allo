//! Outbound prompt/history preparation, automation-result compaction, and
//! byte-stable context window trimming.
//!
//! Never mutates persisted session history; applies multimodal image budgets
//! and stable truncation markers before provider requests.

use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, UserContent, UserMessage};

use super::message_codec::{
    log_preview, now_ms, repair_tool_call_history_with_provenance,
    to_agent_message,
};
use super::prompt_cache_fence::stable_truncate_chars;
use crate::multimodal::{
    MultimodalWindowBudget, apply_multimodal_window,
    build_user_content_with_images,
};
use crate::session::SessionRole;
use crate::types::{
    AutomationRunOutcome, ContentBlock, Message, MessageSource, Role,
};

/// Maximum Unicode scalar chars retained per tool result before host context
/// compaction trims the tail.
pub(super) const MAX_TOOL_RESULT_CHARS: usize = 32_000;

/// Keep only the newest scheduled automation results at full text in outbound
/// LLM history; older ones are compacted to a 1-line header + short summary.
const MAX_FULL_AUTOMATION_RESULTS_IN_CONTEXT: usize = 3;
const COMPACT_AUTOMATION_SUMMARY_CHARS: usize = 240;

/// Host-classified provenance captured BEFORE outbound codec conversion flattens
/// non-human turns (automation, card resumes, system events, Worker instructions)
/// into provider-facing `AgentMessage::User` messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MessageProvenance {
    /// Verified direct human submission on a Standard/Router session.
    HumanSubmission,
    /// Scheduled automation result (typed or legacy system event).
    Automation,
    /// Internal card/disambiguation/approval resume prompt.
    CardResume,
    /// Internal host system event (e.g., `work_event_batch`).
    SystemEvent,
    /// Router-derived or restarted Worker instruction.
    WorkerInstruction,
    /// Model assistant message or tool result.
    ModelOrTool,
    /// Runtime-injected or unproven provenance (never promoted as human input).
    Unknown,
}

impl MessageProvenance {
    #[must_use]
    pub(super) const fn is_genuine_human(self) -> bool {
        matches!(self, Self::HumanSubmission)
    }
}

pub(super) struct PreparedOutboundInputs {
    pub(super) prompts: Vec<AgentMessage>,
    pub(super) prompt_provenance: MessageProvenance,
    pub(super) history: Vec<AgentMessage>,
    pub(super) history_provenance: Vec<MessageProvenance>,
    pub(super) live_image_count: usize,
}

fn is_internal_control_or_resume_text(text: &str) -> bool {
    let trimmed = text.trim();
    const INTERNAL_PREFIXES: &[&str] = &[
        "[WorkEventBatch]",
        "[CardChoiceConfirmed]",
        "[ToolApproved]",
        "[ToolDenied]",
        "[UserApproved]",
        "[UserDenied]",
        "[ScopeApproved]",
        "[ScopeApprovalInvalidated]",
        "[ApprovalInvalidated]",
        "[GoalContinuation]",
        "[Scheduled automation result]",
        "[Scheduled automation result (summary)]",
        "[已确认修改目标：",
    ];
    INTERNAL_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
        || text.contains("\n\n[已确认修改目标：")
}

/// Classifies a persisted host [`Message`] BEFORE codec conversion loses
/// `MessageSource`, `dispatch_receipt_id`, `display_text`, and `SessionRole`.
#[must_use]
pub(super) fn classify_host_message(
    message: &Message,
    session_role: SessionRole,
) -> MessageProvenance {
    if message.role == Role::Assistant
        || matches!(
            message.source,
            MessageSource::Model { .. } | MessageSource::Tool { .. }
        )
    {
        return MessageProvenance::ModelOrTool;
    }
    match &message.source {
        MessageSource::AutomationResult(_) => MessageProvenance::Automation,
        MessageSource::SystemEvent { event_kind }
            if event_kind == "automation_result" =>
        {
            MessageProvenance::Automation
        }
        MessageSource::SystemEvent { .. } | MessageSource::Reminder { .. } => {
            MessageProvenance::SystemEvent
        }
        MessageSource::CardResume => MessageProvenance::CardResume,
        MessageSource::User if message.role == Role::User => {
            if session_role == SessionRole::Worker {
                return MessageProvenance::WorkerInstruction;
            }
            if message.display_text.as_deref() == Some("") {
                return MessageProvenance::CardResume;
            }
            let text = message.text();
            if is_internal_control_or_resume_text(&text) {
                return MessageProvenance::CardResume;
            }
            MessageProvenance::HumanSubmission
        }
        _ => MessageProvenance::Unknown,
    }
}

/// Classifies the active turn's prompt BEFORE wrapping into `AgentMessage::User`.
#[must_use]
pub(super) fn classify_prompt_provenance(
    prompt: &str,
    prompt_source: Option<&MessageSource>,
    session_role: SessionRole,
) -> MessageProvenance {
    if session_role == SessionRole::Worker {
        return MessageProvenance::WorkerInstruction;
    }
    match prompt_source {
        Some(MessageSource::AutomationResult(_)) => {
            MessageProvenance::Automation
        }
        Some(MessageSource::SystemEvent { event_kind })
            if event_kind == "automation_result" =>
        {
            MessageProvenance::Automation
        }
        Some(
            MessageSource::SystemEvent { .. } | MessageSource::Reminder { .. },
        ) => MessageProvenance::SystemEvent,
        Some(MessageSource::CardResume) => MessageProvenance::CardResume,
        Some(MessageSource::User) => {
            if is_internal_control_or_resume_text(prompt) {
                MessageProvenance::CardResume
            } else {
                MessageProvenance::HumanSubmission
            }
        }
        Some(MessageSource::Model { .. } | MessageSource::Tool { .. })
        | None => MessageProvenance::Unknown,
    }
}

fn image_refs(blocks: &[ContentBlock]) -> Vec<&ContentBlock> {
    blocks
        .iter()
        .filter(|b| matches!(b, ContentBlock::Image { .. }))
        .collect()
}

fn is_automation_result_message(message: &Message) -> bool {
    match &message.source {
        MessageSource::AutomationResult(_) => true,
        MessageSource::SystemEvent { event_kind } => {
            event_kind == "automation_result"
        }
        _ => false,
    }
}

fn compact_automation_result_text(message: &Message) -> String {
    const PREFIX: &str = "[Scheduled automation result]\n";
    let raw = message.text();
    let rest = raw.strip_prefix(PREFIX).unwrap_or(&raw);
    let (header, body) = if let MessageSource::AutomationResult(meta) =
        &message.source
    {
        let outcome = match meta.outcome {
            AutomationRunOutcome::Succeeded => "succeeded",
            AutomationRunOutcome::Partial => "partial",
            AutomationRunOutcome::ScheduleExpired => "schedule_expired",
            AutomationRunOutcome::Failed => "failed",
            AutomationRunOutcome::Interrupted => "interrupted",
        };
        let duration = meta
            .duration_secs
            .map_or_else(String::new, |secs| format!(", {secs}s"));
        let title = meta.title.trim();
        let header = if title.is_empty() {
            format!(
                "[Scheduled automation result (summary)] ({outcome}{duration})"
            )
        } else {
            format!(
                "[Scheduled automation result (summary)] {title} ({outcome}{duration})"
            )
        };
        let body = rest
            .split_once("\n\n")
            .map_or(rest, |(_, body)| body)
            .trim();
        (header, body)
    } else {
        let (raw_header, body) = if let Some((h, b)) = rest.split_once("\n\n") {
            (h.lines().next().unwrap_or("").trim(), b.trim())
        } else if let Some((h, b)) = rest.split_once('\n') {
            (h.trim(), b.trim())
        } else {
            ("", rest.trim())
        };
        let header = if raw_header.is_empty() {
            "[Scheduled automation result (summary)]".to_owned()
        } else {
            format!(
                "[Scheduled automation result (summary)] {}",
                log_preview(raw_header, 120)
            )
        };
        (header, body)
    };
    let collapsed: String =
        body.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        header
    } else {
        let summary = log_preview(&collapsed, COMPACT_AUTOMATION_SUMMARY_CHARS);
        format!("{header}\n{summary}")
    }
}

pub(super) fn prepare_outbound_inputs(
    history_messages: &[Message],
    prompt: &str,
    prompt_images: &[ContentBlock],
    supports_vision: bool,
    session_role: SessionRole,
    prompt_source: Option<&MessageSource>,
) -> Result<PreparedOutboundInputs, String> {
    let budget = MultimodalWindowBudget::default();
    let (mut rem_turns, mut rem_total, mut live_total) =
        (budget.recent_image_turns, budget.max_total_images, 0_usize);
    let mut take_slots = |count: usize, avail: usize| -> usize {
        if !supports_vision || count == 0 || rem_turns == 0 || avail == 0 {
            return 0;
        }
        rem_turns -= 1;
        count.min(budget.max_images_per_turn).min(avail)
    };

    let p_refs = image_refs(prompt_images);
    let p_slots = take_slots(p_refs.len(), rem_total);
    let (prompt_content, p_live) = build_user_content_with_images(
        prompt,
        &p_refs,
        p_slots,
        supports_vision,
    );
    rem_total = rem_total.saturating_sub(p_live);
    live_total = live_total.saturating_add(p_live);

    let mut remaining_full_auto = MAX_FULL_AUTOMATION_RESULTS_IN_CONTEXT;
    let mut compact_auto = vec![false; history_messages.len()];
    for (idx, msg) in history_messages.iter().enumerate().rev() {
        if is_automation_result_message(msg) {
            if remaining_full_auto > 0 {
                remaining_full_auto -= 1;
            } else {
                compact_auto[idx] = true;
            }
        }
    }

    let mut hist_user = vec![None; history_messages.len()];
    if supports_vision {
        for (idx, msg) in history_messages.iter().enumerate().rev() {
            if msg.role != Role::User || compact_auto[idx] {
                continue;
            }
            let refs = image_refs(&msg.content);
            if refs.is_empty() {
                continue;
            }
            let slots = take_slots(refs.len(), rem_total);
            let (content, live) =
                build_user_content_with_images(&msg.text(), &refs, slots, true);
            rem_total = rem_total.saturating_sub(live);
            live_total = live_total.saturating_add(live);
            hist_user[idx] = Some(content);
        }
    }

    let mut tagged_history = Vec::with_capacity(history_messages.len());
    for (idx, msg) in history_messages.iter().enumerate() {
        let provenance = classify_host_message(msg, session_role);
        if compact_auto[idx] {
            tagged_history.push((
                AgentMessage::User(UserMessage::new(
                    UserContent::Text(compact_automation_result_text(msg)),
                    now_ms(),
                )),
                provenance,
            ));
        } else if let Some(uc) = hist_user[idx].take() {
            tagged_history.push((
                AgentMessage::User(UserMessage::new(uc, now_ms())),
                provenance,
            ));
        } else if let Some(conv) = to_agent_message(msg)? {
            tagged_history.push((conv, provenance));
        }
    }
    let repaired = repair_tool_call_history_with_provenance(
        tagged_history,
        MessageProvenance::ModelOrTool,
    );
    let mut history = Vec::with_capacity(repaired.len());
    let mut history_provenance = Vec::with_capacity(repaired.len());
    for (msg, prov) in repaired {
        history.push(msg);
        history_provenance.push(prov);
    }
    Ok(PreparedOutboundInputs {
        prompts: vec![AgentMessage::User(UserMessage::new(
            prompt_content,
            now_ms(),
        ))],
        prompt_provenance: classify_prompt_provenance(
            prompt,
            prompt_source,
            session_role,
        ),
        history,
        history_provenance,
        live_image_count: live_total,
    })
}

/// Applies multimodal image budgets and byte-stable per-tool-result length
/// truncation without dropping history turns.
pub(super) fn sanitize_outbound_messages(messages: &mut Vec<AgentMessage>) {
    apply_multimodal_window(messages, MultimodalWindowBudget::default());
    for message in messages {
        if let AgentMessage::ToolResult(result) = message {
            for block in &mut result.content {
                if let Content::Text(text) = block
                    && let Some(trimmed) =
                        stable_truncate_chars(&text.text, MAX_TOOL_RESULT_CHARS)
                {
                    text.text = trimmed;
                }
            }
        }
    }
}
