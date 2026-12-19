//! One turn of the pi loop with host-owned messages, scaled cycle guards,
//! side-effect retry boundaries, and dual-breakpoint prompt cache fencing.
//!
//! Thin facade module declaring the cohesive submodules under `loop_runner/`.

use std::collections::HashSet;
use std::sync::Arc;

use rpi_agent::AgentTool;
use rpi_ai::model::{
    MaxTokensField, OpenaiCompletionsCompat, OpenaiThinkingFormat,
    StreamingProtocolCompat,
};
use rpi_ai::types::{Api, ThinkingLevel};

use crate::multimodal::VisionDowngradeReason;
use crate::session::{PendingCard, SessionRole};
use crate::tools::ActivatedToolSet;
use crate::types::{CancelToken, ContentBlock, Message, MessageSource};

mod checkpoint_evidence;
mod compaction_budget;
mod context_compaction;
pub mod cycle_guard;
mod directive_classifier;
mod loop_hooks;
pub(crate) mod message_codec;
pub mod prompt_cache_fence;
pub mod retry_boundary;
mod retry_stream_guard;
mod same_error_breaker;
mod segmented_compaction;
mod sidecar_completion;
mod turn_executor;
mod turn_outcome;

pub use compaction_budget::{
    MESSAGE_OVERHEAD, estimate_text_tokens, output_reserve_tokens,
};
pub use cycle_guard::{
    CYCLE_GUARD_BASELINE_MAX_TURNS, CycleGuard, CycleGuardThresholds,
    CycleTrip, ToolOutcomeClass, args_only_call_signature,
    classify_tool_outcome,
};
pub use message_codec::log_preview;
pub use prompt_cache_fence::{
    CacheReadTelemetry, CoreSkillRef, PromptCacheFence, PromptCacheLayout,
    STABLE_OMITTED_MARKER, STABLE_TRUNCATION_SUFFIX, stable_cache_key,
    stable_truncate_chars,
};
pub use retry_boundary::{
    DEFAULT_BASE_BACKOFF, DEFAULT_READONLY_MAX_RETRIES, MAX_AUTO_RETRY_AFTER,
    RetryBoundaryContext, RetryBoundaryController, RetryDecision,
    RetryErrorKind, RetryRedLine, ToolEffectClass,
};
pub use same_error_breaker::canonical_tool_args_json;
pub use sidecar_completion::{
    complete_structured_with_stream, complete_structured_with_telemetry,
    complete_text_with_telemetry,
};
pub use turn_executor::{run_ephemeral_read_turn, run_turn};

/// Hard ceiling on assistant/tool-loop turns inside a single submission.
pub const MAX_TOOL_TURNS_PER_SUBMISSION: usize = 24;

/// Provider route for one run. Credentials live in the stream function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelRoute {
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub context_window: u64,
    pub max_tokens: u64,
    pub turn_id: Option<String>,
    pub session_id: Option<String>,
    pub supports_vision: bool,
    /// Business intent for this run's thinking. `None` leaves the endpoint's
    /// own default untouched; `Some(Off)` explicitly disables; `Some(level)`
    /// enables at that level. Only honoured when [`Self::thinking_wire`] is set.
    pub thinking: Option<ThinkingLevel>,
    /// Wire dialect the endpoint uses to switch thinking. Set by the host that
    /// knows the endpoint (e.g. the Flowy gateway); `None` for endpoints where
    /// no thinking switch is sent.
    pub thinking_wire: Option<OpenaiThinkingFormat>,
}

impl ModelRoute {
    #[must_use]
    pub fn rpi_model(&self) -> rpi_ai::Model {
        let mut model = rpi_ai::Model::new(
            self.model.clone(),
            self.model.clone(),
            Api::OpenaiCompletions,
            self.provider.clone(),
            self.base_url.clone(),
        );
        model.context_window = self.context_window;
        model.max_tokens = self.max_tokens;
        if self.supports_vision
            && !model.input.contains(&rpi_ai::types::InputModality::Image)
        {
            model.input.push(rpi_ai::types::InputModality::Image);
        }
        if let (Some(_), Some(format)) = (self.thinking, self.thinking_wire) {
            // Marking the model reasoning-capable is what lets rpi-ai emit the
            // thinking switch; pin `max_tokens` so the wire shape is unchanged.
            model.reasoning = true;
            model.compat = Some(StreamingProtocolCompat::OpenaiCompletions(
                OpenaiCompletionsCompat {
                    thinking_format: Some(format),
                    max_tokens_field: Some(MaxTokensField::MaxTokens),
                    ..Default::default()
                },
            ));
        }
        model
    }
}

/// One pending host decision. Clones share a single claim, never a cached approval.
type ReviewTask = Box<dyn FnOnce() -> PreToolDecision + Send>;
#[derive(Clone)]
pub struct ReviewHook(Arc<std::sync::Mutex<Option<ReviewTask>>>);

impl std::fmt::Debug for ReviewHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReviewHook(..)")
    }
}
impl PartialEq for ReviewHook {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ReviewHook {}

impl ReviewHook {
    pub fn new(
        task: impl FnOnce() -> PreToolDecision + Send + 'static,
    ) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(Box::new(task)))))
    }

    async fn resolve(self) -> PreToolDecision {
        let task = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(task) = task
            && let Ok(decision) = tokio::task::spawn_blocking(task).await
            && !matches!(decision, PreToolDecision::Review(_))
        {
            return decision;
        }
        PreToolDecision::Deny {
            reason: "STALE_APPROVAL: review unavailable".into(),
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn review_can_be_claimed_only_once() {
    let pending = ReviewHook::new(|| PreToolDecision::Allow);
    let (a, b) = tokio::join!(pending.clone().resolve(), pending.resolve());
    assert!(matches!(
        (a, b),
        (PreToolDecision::Allow, PreToolDecision::Deny { .. })
            | (PreToolDecision::Deny { .. }, PreToolDecision::Allow)
    ));
}

/// Decision returned by a host-owned [`PreToolHook`] inside `before_tool_call`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreToolDecision {
    Review(ReviewHook),
    Allow,
    Deny {
        reason: String,
    },
    Ask {
        target_summary: String,
        args_hash: String,
        risk_reason: String,
        command_preview: String,
    },
    SuspendWithCard {
        card: PendingCard,
        reason: String,
    },
}

/// Host pre-execution hook receiving the tool call ID, name, and arguments.
pub type PreToolHook = Arc<
    dyn Fn(&str, &str, &serde_json::Value) -> PreToolDecision + Send + Sync,
>;

/// Host callback notified when a turn carrying images falls back to text path refs.
pub type VisionDowngradeHook = Arc<dyn Fn(VisionDowngradeReason) + Send + Sync>;

/// Inputs for one turn.
#[derive(Default)]
pub struct TurnRequest {
    pub session_id: Option<String>,
    pub session_role: SessionRole,
    pub system: String,
    pub history: Vec<Message>,
    pub prompt: String,
    pub prompt_source: Option<MessageSource>,
    pub prompt_images: Vec<ContentBlock>,
    pub route: ModelRoute,
    pub tools: Vec<Arc<dyn AgentTool>>,
    pub deferred_tools: Vec<Arc<dyn AgentTool>>,
    pub activated_tools: Option<ActivatedToolSet>,
    pub read_only_tools: HashSet<String>,
    pub signal: CancelToken,
    pub pre_tool_hook: Option<PreToolHook>,
    pub on_vision_downgrade: Option<VisionDowngradeHook>,
    pub max_turns: Option<usize>,
    pub committed_wal_seq: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub ledger_seq: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub core_skills: Vec<CoreSkillRef>,
    pub dynamic_context_tail: Option<String>,
    pub retry_boundary: Option<RetryBoundaryController>,
    pub cache_retention: Option<rpi_ai::provider::CacheRetention>,
    pub cache_key_namespace: Option<&'static str>,
}

impl std::fmt::Debug for TurnRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnRequest")
            .field("history", &self.history.len())
            .field("prompt_len", &self.prompt.len())
            .field("prompt_images", &self.prompt_images.len())
            .field("route", &self.route)
            .field("tools", &self.tools.len())
            .field("deferred_tools", &self.deferred_tools.len())
            .field("read_only_tools", &self.read_only_tools.len())
            .field("max_turns", &self.max_turns)
            .field("core_skills", &self.core_skills.len())
            .field("has_pre_tool_hook", &self.pre_tool_hook.is_some())
            .field(
                "has_on_vision_downgrade",
                &self.on_vision_downgrade.is_some(),
            )
            .finish_non_exhaustive()
    }
}

/// Structured incomplete-stop reason when a turn cannot finish cleanly without
/// rolling back already-persisted work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncompleteStopReason {
    ContextLimitExceeded { written_files: Vec<String> },
    NeedsVerification { reason: String },
}

/// What the loop produced, in host vocabulary.
#[derive(Debug)]
pub struct TurnResult {
    pub messages: Vec<Message>,
    pub outcome: LoopOutcome,
    pub error: Option<String>,
    pub pending_approval: Option<PendingCard>,
    pub vision_downgraded: Option<VisionDowngradeReason>,
    pub incomplete: Option<IncompleteStopReason>,
    pub written_files: Vec<String>,
    pub cache_telemetry: CacheReadTelemetry,
}

/// Inputs for one-shot structured JSON completion via a single typed tool call.
#[derive(Clone, Debug)]
pub struct StructuredRequest {
    pub session_id: Option<String>,
    pub system: String,
    pub prompt: String,
    pub tool_name: String,
    pub tool_description: String,
    pub schema: serde_json::Value,
    pub route: ModelRoute,
    pub signal: CancelToken,
}

/// Terminal state of one turn, derived from the last assistant message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopOutcome {
    Completed,
    Failed,
    Aborted,
    WaitingForUser,
}

#[cfg(test)]
use crate::retry_policy::is_transient_tool_error;
#[cfg(test)]
use context_compaction::{MAX_TOOL_RESULT_CHARS, MessageProvenance};
#[cfg(test)]
use loop_hooks::{
    TOOL_TURN_FINAL_TEXT, TOOL_TURN_STEERING_AT, TOOL_TURN_STEERING_TEXT,
};
#[cfg(test)]
use message_codec::{repair_tool_call_history, to_agent_message, user_text};
#[cfg(test)]
use same_error_breaker::{
    SameErrorTrip, breaker_log_target,
    should_trip_same_error_breaker_with_readonly,
};
#[cfg(test)]
use segmented_compaction::CompactionPolicy;
#[cfg(test)]
use sidecar_completion::{
    complete_structured_with_streams_and_telemetry,
    complete_text_with_stream_and_telemetry,
};
#[cfg(test)]
use turn_outcome::failure_detail;

#[cfg(test)]
fn prepare_outbound_inputs(
    history_messages: &[Message],
    prompt: &str,
    prompt_images: &[ContentBlock],
    supports_vision: bool,
) -> Result<context_compaction::PreparedOutboundInputs, String> {
    context_compaction::prepare_outbound_inputs(
        history_messages,
        prompt,
        prompt_images,
        supports_vision,
        SessionRole::Standard,
        Some(&MessageSource::User),
    )
}

#[cfg(test)]
fn compact_segmented_history(
    messages: Vec<rpi_agent::AgentMessage>,
    policy: CompactionPolicy,
) -> Vec<rpi_agent::AgentMessage> {
    let provenances: Vec<MessageProvenance> = messages
        .iter()
        .map(|msg| match msg {
            rpi_agent::AgentMessage::User(_) => {
                MessageProvenance::HumanSubmission
            }
            _ => MessageProvenance::ModelOrTool,
        })
        .collect();
    segmented_compaction::compact_segmented_history_with_provenance(
        messages,
        &provenances,
        &HashSet::new(),
        policy,
    )
}

#[cfg(test)]
fn should_trip_same_error_breaker(
    new_messages: &[rpi_agent::AgentMessage],
) -> Option<SameErrorTrip> {
    should_trip_same_error_breaker_with_readonly(new_messages, &HashSet::new())
}

#[cfg(test)]
fn to_host_messages(new_messages: &[rpi_agent::AgentMessage]) -> Vec<Message> {
    message_codec::to_host_messages(
        new_messages,
        TOOL_TURN_STEERING_TEXT,
        TOOL_TURN_FINAL_TEXT,
    )
}

#[cfg(test)]
#[path = "loop_runner_tests.rs"]
mod tests;
