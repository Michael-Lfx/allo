//! Approximate token budget estimation, decimal context-window ceiling,
//! soft-compaction policy thresholds, and old-turn `Content::Thinking` pruning
//! for segmented history compaction.
//!
//! All token figures are conservative heuristic estimates (not exact model
//! tokenizer counts). Does not perform stratum cutting or checkpoint rendering.

use std::fmt;
use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use flowy_agent_store::BudgetPolicyTable;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use rpi_agent::{AgentMessage, AgentTool};
use rpi_ai::types::{
    Content, Context as RpiContext, ImageContent, Message as RpiMessage,
    UserContent,
};

use crate::multimodal::{
    MAX_ENCODED_IMAGE_BYTES, MAX_IMAGE_DECODE_ALLOC_BYTES, MAX_IMAGE_DIMENSION,
    MAX_IMAGE_LONG_EDGE, MAX_IMAGE_PIXELS, MAX_IMAGE_RAW_BYTES,
    normalize_vision_image_mime,
};

/// Conservative finite fallback window when provider `context_window == 0`.
/// Never treated as unbounded/infinite.
const UNKNOWN_CONTEXT_WINDOW_FALLBACK_TOKENS: usize = 64_000;
/// Nominal safety margin deducted from `W - output_reserve` on standard windows.
/// Scaled down proportionally on small windows so input budget is never starved.
const DEFAULT_SAFETY_MARGIN_TOKENS: usize = 4_000;
/// Soft-compaction trigger ratio as a percentage of available input budget `B`.
const SOFT_TRIGGER_PERCENT: usize = 85;
/// Soft-compaction target ratio as a percentage of available input budget `B`.
const SOFT_TARGET_PERCENT: usize = 55;
/// Maximum recent tail tokens reserved when possible.
const MAX_KEEP_RECENT_TOKENS: usize = 24_000;
/// Fixed per-tool JSON schema framing overhead in approximate token estimates.
const TOOL_SCHEMA_OVERHEAD: usize = 16;
/// Fixed per-tool-call JSON framing overhead in approximate token estimates.
const TOOL_CALL_OVERHEAD: usize = 16;
/// Conservative vision token ceiling for a max-bounded (`1568x1568`) image.
const MAX_BOUNDED_IMAGE_TOKENS: usize = 3_279;
/// Fixed per-message framing overhead in approximate token estimates.
pub const MESSAGE_OVERHEAD: usize = 4;

/// Resolves the effective decimal hard context-window ceiling `W`:
/// - Trusted provider window (`context_window > 0`): `min(context_window, 300_000)`
///   so large routes (e.g. 1M) are capped at 300,000 while smaller windows are
///   never enlarged.
/// - Unknown window (`context_window == 0`): conservative finite fallback
///   (`64_000`), never infinite.
#[must_use]
pub(super) fn effective_context_window(context_window: u64) -> usize {
    let hard_cap =
        BudgetPolicyTable::default().context_window_hard_cap_tokens();
    if context_window == 0 {
        UNKNOWN_CONTEXT_WINDOW_FALLBACK_TOKENS.min(hard_cap)
    } else {
        usize::try_from(context_window)
            .unwrap_or(usize::MAX)
            .min(hard_cap)
    }
}

/// Computes the single output-token reserve for an already-resolved effective
/// window `W`. Deducted once per request (never double-counted).
#[must_use]
pub(super) fn effective_output_reserve(
    effective_window: usize,
    max_tokens: u64,
) -> usize {
    if max_tokens > 0 {
        usize::try_from(max_tokens).unwrap_or(usize::MAX)
    } else {
        (effective_window / 10)
            .clamp(256, 4_096)
            .min(effective_window / 2)
    }
}

/// Computes the conservative safety margin deducted alongside `output_reserve`
/// to form available input budget `B`. Uses `4_000` on standard windows and
/// scales down proportionally (`<= 10%` of `W - output_reserve`) on small
/// windows.
#[must_use]
pub(super) fn safety_margin_tokens(
    effective_window: usize,
    output_reserve: usize,
) -> usize {
    let pre_margin_input = effective_window.saturating_sub(output_reserve);
    DEFAULT_SAFETY_MARGIN_TOKENS.min(pre_margin_input / 10)
}

/// Resolved per-request context window envelope and soft-compaction thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ContextBudget {
    pub(super) hard_window: usize,
    pub(super) output_reserve: usize,
    pub(super) policy: CompactionPolicy,
}

impl ContextBudget {
    /// Computes the per-request hard ceiling `W`, single output reserve,
    /// adapted safety margin, available input budget `B`, and 85%/55%
    /// soft-compaction policy.
    #[must_use]
    pub(super) fn for_route(context_window: u64, max_tokens: u64) -> Self {
        let hard_window = effective_context_window(context_window);
        let output_reserve = effective_output_reserve(hard_window, max_tokens);
        let safety_margin = safety_margin_tokens(hard_window, output_reserve);
        let available_input_budget = hard_window
            .saturating_sub(output_reserve)
            .saturating_sub(safety_margin);
        let policy =
            CompactionPolicy::from_available_input(available_input_budget);
        Self {
            hard_window,
            output_reserve,
            policy,
        }
    }

    #[must_use]
    pub(super) fn safety_margin(self) -> usize {
        safety_margin_tokens(self.hard_window, self.output_reserve)
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn available_input_budget(self) -> usize {
        self.hard_window
            .saturating_sub(self.output_reserve)
            .saturating_sub(self.safety_margin())
    }
}

/// Hysteresis token thresholds governing segmented history compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactionPolicy {
    pub(super) trigger: usize,
    pub(super) target: usize,
    pub(super) keep_recent: usize,
}

impl CompactionPolicy {
    /// Derives the default soft-compaction policy for a provider
    /// `context_window` with default output reserve (`max_tokens == 0`).
    #[cfg(test)]
    #[must_use]
    pub(super) fn for_context_window(context_window: u64) -> Self {
        ContextBudget::for_route(context_window, 0).policy
    }

    /// Derives soft-compaction thresholds from available input budget `B`:
    /// `trigger = 85% * B`, `target = 55% * B`. Replaces the legacy 150K cap
    /// rather than stacking it, and never enlarges small windows.
    #[must_use]
    pub(super) fn from_available_input(available_input_budget: usize) -> Self {
        let trigger =
            available_input_budget.saturating_mul(SOFT_TRIGGER_PERCENT) / 100;
        let target =
            available_input_budget.saturating_mul(SOFT_TARGET_PERCENT) / 100;
        let keep_recent = (trigger.saturating_mul(16) / 100)
            .min(MAX_KEEP_RECENT_TOKENS)
            .min(target);
        Self {
            trigger,
            target,
            keep_recent,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(super) fn from_trigger_tokens(trigger_tokens: usize) -> Self {
        let trigger = trigger_tokens;
        let target =
            trigger.saturating_mul(SOFT_TARGET_PERCENT) / SOFT_TRIGGER_PERCENT;
        let keep_recent = (trigger.saturating_mul(16) / 100)
            .min(MAX_KEEP_RECENT_TOKENS)
            .min(target);
        Self {
            trigger,
            target,
            keep_recent,
        }
    }

    #[must_use]
    pub(super) const fn segment_budget(self) -> usize {
        let delta = self.trigger.saturating_sub(self.target);
        if delta == 0 {
            1
        } else if self.trigger >= 512 && delta < 256 {
            256
        } else {
            delta
        }
    }
}

/// Structured fail-closed rejection when even maximum safe compaction cannot
/// fit the estimated outbound request envelope inside effective hard window `W`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BudgetExceededError {
    pub(super) total_tokens: usize,
    pub(super) context_window: usize,
    pub(super) system_tokens: usize,
    pub(super) tools_tokens: usize,
    pub(super) message_tokens: usize,
    pub(super) dynamic_tail_tokens: usize,
    pub(super) output_reserve_tokens: usize,
    pub(super) unbounded_image_reason: Option<&'static str>,
}

impl fmt::Display for BudgetExceededError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safety_margin = safety_margin_tokens(
            self.context_window,
            self.output_reserve_tokens,
        );
        f.write_str("context_limit_exceeded: ")?;
        if let Some(reason) = self.unbounded_image_reason {
            write!(f, "outbound image blocked ({reason}); ")?;
        }
        write!(
            f,
            "final request estimate ({} estimated tokens including safety margin: system={}, tools={}, messages={}, dynamic_tail={}, output_reserve={}, safety_margin={safety_margin}) exceeds effective context window ({} tokens) after maximum safe compaction",
            self.total_tokens,
            self.system_tokens,
            self.tools_tokens,
            self.message_tokens,
            self.dynamic_tail_tokens,
            self.output_reserve_tokens,
            self.context_window,
        )
    }
}

/// CJK-aware conservative heuristic token estimate (~4 ASCII chars/token,
/// ~1.5 non-ASCII chars/token). Approximation only; not exact tokenization.
#[must_use]
pub fn estimate_text_tokens(text: &str) -> usize {
    let mut ascii = 0_usize;
    let mut non_ascii = 0_usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    let ascii_tokens = ascii.div_ceil(4);
    let non_ascii_tokens = non_ascii.saturating_mul(2).div_ceil(3);
    ascii_tokens.saturating_add(non_ascii_tokens)
}

#[must_use]
pub(super) fn estimate_system_tokens(system_prompt: &str) -> usize {
    if system_prompt.is_empty() {
        0
    } else {
        estimate_text_tokens(system_prompt).saturating_add(MESSAGE_OVERHEAD)
    }
}

#[must_use]
pub(super) fn estimate_dynamic_tail_tokens(tail: Option<&str>) -> usize {
    tail.filter(|text| !text.is_empty()).map_or(0, |text| {
        estimate_text_tokens(text).saturating_add(MESSAGE_OVERHEAD)
    })
}

#[must_use]
pub(super) fn estimate_tool_schema_tokens(
    name: &str,
    description: &str,
    parameters_json: &str,
) -> usize {
    estimate_text_tokens(name)
        .saturating_add(estimate_text_tokens(description))
        .saturating_add(estimate_text_tokens(parameters_json))
        .saturating_add(TOOL_SCHEMA_OVERHEAD)
}

#[must_use]
pub(super) fn estimate_tools_tokens(tools: &[Arc<dyn AgentTool>]) -> usize {
    tools
        .iter()
        .map(|tool| {
            let schema = tool.schema();
            estimate_tool_schema_tokens(
                &schema.name,
                &schema.description,
                &schema.parameters.as_value().to_string(),
            )
        })
        .sum()
}

#[must_use]
pub fn output_reserve_tokens(context_window: u64, max_tokens: u64) -> usize {
    if context_window == 0 {
        return usize::try_from(max_tokens).unwrap_or(0);
    }
    if max_tokens > 0 {
        usize::try_from(max_tokens).unwrap_or(usize::MAX)
    } else {
        let window = usize::try_from(context_window).unwrap_or(usize::MAX);
        (window / 10).clamp(256, 4_096).min(window / 2)
    }
}

enum ImageClass {
    Bounded(u32, u32),
    Oversized(u32, u32, usize, Vec<u8>),
    Unbounded(&'static str, usize),
}

/// Conservative pixel/tile vision envelope (heuristic, not an exact tokenizer):
/// covers `ceil(w*h/750)`, 512-tile (`85+170*tx*ty`), 768-tile (`258*gx*gy`),
/// with a shared `1_024` per-image floor.
fn vision_tokens_for_dims(width: u32, height: u32) -> usize {
    let (w, h) = (u64::from(width), u64::from(height));
    let t512 = w.div_ceil(512).saturating_mul(h.div_ceil(512));
    let t768 = w.div_ceil(768).saturating_mul(h.div_ceil(768));
    // User, Assistant, and ToolResult images share the same conservative 1,024
    // per-image floor (keeping the larger estimate) to protect the original
    // 4,096 small-window 4-image rejection contract: 4 images >= 4,096 tokens
    // plus output reserve/text exceed 4,096 and must be rejected before send.
    let est = w
        .saturating_mul(h)
        .div_ceil(750)
        .max(85_u64.saturating_add(170_u64.saturating_mul(t512)))
        .max(258_u64.saturating_mul(t768))
        .max(1_024);
    usize::try_from(est).unwrap_or(usize::MAX)
}

fn open_checked_decoder(raw: &[u8]) -> Result<impl ImageDecoder, &'static str> {
    let mut rdr = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .map_err(|_| "unreadable_image_header")?;
    if !matches!(
        rdr.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return Err("unsupported_raster_format");
    }
    let mut lim = Limits::default();
    lim.max_image_width = Some(MAX_IMAGE_DIMENSION);
    lim.max_image_height = Some(MAX_IMAGE_DIMENSION);
    lim.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    rdr.limits(lim);
    rdr.into_decoder()
        .map_err(|_| "invalid_or_oversized_header")
}

fn classify_image(img: &ImageContent) -> ImageClass {
    let bad = |reason: &'static str, dims: Option<(u32, u32)>| {
        let d = dims.map_or(0, |(w, h)| vision_tokens_for_dims(w, h));
        let p = if img.data.len() > MAX_ENCODED_IMAGE_BYTES.div_ceil(3) * 4 {
            img.data.len().div_ceil(4)
        } else {
            estimate_text_tokens(&img.data)
        };
        ImageClass::Unbounded(reason, MAX_BOUNDED_IMAGE_TOKENS.max(d).max(p))
    };
    if normalize_vision_image_mime(&img.mime_type, None).is_none() {
        return bad("unsupported_mime", None);
    }
    if img.data.is_empty()
        || u64::try_from(img.data.len()).unwrap_or(u64::MAX)
            > MAX_IMAGE_RAW_BYTES.div_ceil(3) * 4
    {
        return bad("raw_payload_exceeds_cap", None);
    }
    let Ok(raw) =
        base64::engine::general_purpose::STANDARD.decode(img.data.as_bytes())
    else {
        return bad("invalid_base64", None);
    };
    if raw.is_empty() {
        return bad("empty_image_data", None);
    }
    let (w, h, bytes) = match open_checked_decoder(&raw) {
        Ok(dec) => {
            let (w, h) = dec.dimensions();
            (w, h, dec.total_bytes())
        }
        Err(reason) => return bad(reason, None),
    };
    if w == 0
        || h == 0
        || w > MAX_IMAGE_DIMENSION
        || h > MAX_IMAGE_DIMENSION
        || u64::from(w).saturating_mul(u64::from(h)) > MAX_IMAGE_PIXELS
        || bytes > MAX_IMAGE_DECODE_ALLOC_BYTES
    {
        let dims = (w > 0 && h > 0).then_some((w, h));
        return bad("image_exceeds_decode_limits", dims);
    }
    if w <= MAX_IMAGE_LONG_EDGE
        && h <= MAX_IMAGE_LONG_EDGE
        && raw.len() <= MAX_ENCODED_IMAGE_BYTES
    {
        ImageClass::Bounded(w, h)
    } else {
        ImageClass::Oversized(w, h, raw.len(), raw)
    }
}

fn reduce_oversized_image(img: &mut ImageContent, raw: &[u8]) {
    let Ok(mut dec) = open_checked_decoder(raw) else {
        return;
    };
    let orient = dec.orientation().unwrap_or(Orientation::NoTransforms);
    let Ok(mut pic) = DynamicImage::from_decoder(dec) else {
        return;
    };
    pic.apply_orientation(orient);
    if pic.width().max(pic.height()) > MAX_IMAGE_LONG_EDGE {
        pic = pic.resize(
            MAX_IMAGE_LONG_EDGE,
            MAX_IMAGE_LONG_EDGE,
            FilterType::Triangle,
        );
    }
    for (edge, q) in [(None, 85), (None, 65), (None, 45), (Some(1_024), 45)] {
        let rgb = match edge {
            Some(e) => pic.resize(e, e, FilterType::Triangle).to_rgb8(),
            None => pic.to_rgb8(),
        };
        let mut buf = Vec::new();
        let ok = JpegEncoder::new_with_quality(&mut buf, q)
            .encode_image(&rgb)
            .is_ok();
        if ok && buf.len() <= MAX_ENCODED_IMAGE_BYTES {
            "image/jpeg".clone_into(&mut img.mime_type);
            img.data = Arc::from(
                base64::engine::general_purpose::STANDARD.encode(&buf),
            );
            return;
        }
    }
}

/// Conservatively reduces decodable oversized images across all roles to fit
/// `MAX_IMAGE_LONG_EDGE` and `MAX_ENCODED_IMAGE_BYTES`.
pub(super) fn normalize_outbound_images(messages: &mut [AgentMessage]) {
    for msg in messages {
        let blocks = match msg {
            AgentMessage::User(u) => match &mut u.content {
                UserContent::Blocks(b) => Some(b.as_mut_slice()),
                UserContent::Text(_) => None,
            },
            AgentMessage::Assistant(a) => Some(a.content.as_mut_slice()),
            AgentMessage::ToolResult(r) => Some(r.content.as_mut_slice()),
            AgentMessage::Custom(_) => None,
        };
        for block in blocks.into_iter().flatten() {
            if let Content::Image(img) = block
                && let ImageClass::Oversized(_, _, _, raw) = classify_image(img)
            {
                reduce_oversized_image(img, &raw);
            }
        }
    }
}

fn measure_blocks(blocks: &[Content]) -> (usize, Option<&'static str>) {
    blocks.iter().fold((0_usize, None), |(toks, bad), b| {
        let (t, err) = match b {
            Content::Text(t) => (estimate_text_tokens(&t.text), None),
            Content::Thinking(t) => (estimate_text_tokens(&t.thinking), None),
            Content::ToolCall(c) => (
                estimate_text_tokens(&c.id)
                    .saturating_add(estimate_text_tokens(&c.name))
                    .saturating_add(
                        c.namespace.as_deref().map_or(0, estimate_text_tokens),
                    )
                    .saturating_add(estimate_text_tokens(
                        &c.arguments.to_string(),
                    ))
                    .saturating_add(TOOL_CALL_OVERHEAD),
                None,
            ),
            Content::Image(img) => match classify_image(img) {
                ImageClass::Bounded(w, h) => {
                    (vision_tokens_for_dims(w, h), None)
                }
                ImageClass::Oversized(w, h, bytes, _) => (
                    vision_tokens_for_dims(w, h).saturating_add(
                        bytes
                            .saturating_sub(MAX_ENCODED_IMAGE_BYTES)
                            .div_ceil(3),
                    ),
                    Some("oversized_image_unreducible"),
                ),
                ImageClass::Unbounded(reason, t) => (t, Some(reason)),
            },
        };
        (toks.saturating_add(t), bad.or(err))
    })
}

fn measure_user_content(
    content: &UserContent,
) -> (usize, Option<&'static str>) {
    match content {
        UserContent::Text(t) => (estimate_text_tokens(t), None),
        UserContent::Blocks(b) => measure_blocks(b),
    }
}

#[must_use]
pub(super) fn first_unbounded_image(
    messages: &[AgentMessage],
) -> Option<&'static str> {
    messages.iter().find_map(|msg| match msg {
        AgentMessage::User(u) => measure_user_content(&u.content).1,
        AgentMessage::Assistant(a) => measure_blocks(&a.content).1,
        AgentMessage::ToolResult(r) => measure_blocks(&r.content).1,
        AgentMessage::Custom(_) => None,
    })
}

/// Estimates outbound token cost of one `AgentMessage`, ALWAYS counting any
/// `Content::Thinking` present and applying role-consistent block accounting.
#[must_use]
pub(super) fn estimate_message_tokens(message: &AgentMessage) -> usize {
    let body = match message {
        AgentMessage::User(u) => measure_user_content(&u.content).0,
        AgentMessage::Assistant(a) => measure_blocks(&a.content).0,
        AgentMessage::ToolResult(r) => measure_blocks(&r.content)
            .0
            .saturating_add(estimate_text_tokens(&r.tool_call_id))
            .saturating_add(estimate_text_tokens(&r.tool_name)),
        AgentMessage::Custom(_) => 0,
    };
    body.saturating_add(MESSAGE_OVERHEAD)
}

/// Pre-send guard verifying a materialized `rpi_ai::types::Context` against
/// `hard_window` and blocking any unreduced oversized/abnormal image.
pub(super) fn verify_rpi_context_budget(
    context: &RpiContext,
    context_window: u64,
    max_tokens: u64,
) -> Result<(), BudgetExceededError> {
    let budget = ContextBudget::for_route(context_window, max_tokens);
    let system_tokens =
        estimate_system_tokens(context.system_prompt.as_deref().unwrap_or(""));
    let tools_tokens: usize = context
        .tools
        .iter()
        .map(|s| {
            estimate_tool_schema_tokens(
                &s.name,
                &s.description,
                &s.parameters.as_value().to_string(),
            )
        })
        .sum();
    let (message_tokens, unbounded_image_reason) = context
        .messages
        .iter()
        .fold((0_usize, None), |(sum, bad), msg| {
            let (body, err) = match msg {
                RpiMessage::User(u) => measure_user_content(&u.content),
                RpiMessage::Assistant(a) => measure_blocks(&a.content),
                RpiMessage::ToolResult(r) => {
                    let (t, err) = measure_blocks(&r.content);
                    (
                        t.saturating_add(estimate_text_tokens(&r.tool_call_id))
                            .saturating_add(estimate_text_tokens(&r.tool_name)),
                        err,
                    )
                }
            };
            (
                sum.saturating_add(body.saturating_add(MESSAGE_OVERHEAD)),
                bad.or(err),
            )
        });
    let total_tokens = system_tokens
        .saturating_add(tools_tokens)
        .saturating_add(message_tokens)
        .saturating_add(budget.output_reserve)
        .saturating_add(budget.safety_margin());
    if total_tokens <= budget.hard_window && unbounded_image_reason.is_none() {
        Ok(())
    } else {
        Err(BudgetExceededError {
            total_tokens,
            context_window: budget.hard_window,
            system_tokens,
            tools_tokens,
            message_tokens,
            dynamic_tail_tokens: 0,
            output_reserve_tokens: budget.output_reserve,
            unbounded_image_reason,
        })
    }
}

/// Removes `Content::Thinking` blocks ONLY from completed prior turns
/// (`idx < active_turn_start`) when the assistant message retains at least one
/// non-thinking block, leaving active-turn reasoning, signatures, and all
/// `ToolCall`/`ToolResult` protocol fields untouched.
pub(super) fn strip_old_thinking_blocks(
    messages: &mut [AgentMessage],
    active_turn_start: usize,
) -> usize {
    let limit = active_turn_start.min(messages.len());
    let mut removed = 0_usize;
    for msg in &mut messages[..limit] {
        let AgentMessage::Assistant(assistant) = msg else {
            continue;
        };
        let has_non_thinking = assistant
            .content
            .iter()
            .any(|b| !matches!(b, Content::Thinking(_)));
        if !has_non_thinking {
            continue;
        }
        let before = assistant.content.len();
        assistant
            .content
            .retain(|b| !matches!(b, Content::Thinking(_)));
        removed = removed
            .saturating_add(before.saturating_sub(assistant.content.len()));
    }
    removed
}
