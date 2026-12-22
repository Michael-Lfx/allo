//! 基于 args-only 签名的缩放死循环熔断器与零提交停滞看门狗。
//!
//! 只哈希 `(tool_name, canonical_args_json)` 的 SHA-256 签名（绝不掺入易变
//! `result`），按 `max_turns` 动态缩放同参、连续全错、A-B-A-B 往复与零提交
//! WAL 停滞阈值，并对用户拒审/取消中性错误保持计数不变。

use std::collections::{HashMap, HashSet};

use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, ToolResultMessage};

use super::same_error_breaker::{canonical_tool_args_json, sha256_hex};

/// Baseline turn cap used to scale [`CycleGuardThresholds`].
pub const CYCLE_GUARD_BASELINE_MAX_TURNS: usize = 30;

/// Thresholds for [`CycleGuard`], scaled proportionally with `max_turns`.
///
/// Baseline at `max_turns = 30`: `8` identical calls / `5` consecutive
/// all-error turns / `4` `A-B-A-B` rounds / `12` zero-commit stall steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CycleGuardThresholds {
    pub max_turns: usize,
    pub identical_call_limit: usize,
    pub consecutive_all_error_limit: usize,
    pub alternating_cycle_rounds: usize,
    pub zero_commit_stall_steps: usize,
}

impl Default for CycleGuardThresholds {
    fn default() -> Self {
        Self::for_max_turns(CYCLE_GUARD_BASELINE_MAX_TURNS)
    }
}

impl CycleGuardThresholds {
    /// Computes loop-guard thresholds scaled by `max_turns` (baseline `30`).
    #[must_use]
    pub fn for_max_turns(max_turns: usize) -> Self {
        let clamped = max_turns.max(1);
        let scale = |base: usize, min_val: usize| -> usize {
            (clamped.saturating_mul(base).saturating_add(15) / 30).max(min_val)
        };
        Self {
            max_turns: clamped,
            identical_call_limit: scale(8, 2),
            consecutive_all_error_limit: scale(5, 2),
            alternating_cycle_rounds: scale(4, 2),
            zero_commit_stall_steps: scale(12, 3),
        }
    }
}

/// Computes the deterministic SHA-256 hex signature of `(tool_name, canonical_args_json)`.
#[must_use]
pub fn args_only_call_signature(
    tool_name: &str,
    args: &serde_json::Value,
) -> String {
    let canonical = canonical_tool_args_json(tool_name, args);
    sha256_hex(canonical.as_bytes())
}

/// Classification of one tool result from the loop-guard perspective.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolOutcomeClass {
    Success,
    Error,
    /// User denial or cancellation: neither increments nor resets counters.
    Neutral,
}

const NEUTRAL_HOST_CODES: [&str; 11] = [
    "USER_DENIED",
    "TOOL_APPROVAL_DENIED",
    "DENIED_BY_USER",
    "USER_REJECTED",
    "APPROVAL_REJECTED",
    "TOOL_APPROVAL_REQUIRED",
    "SCOPE_CONFIRM_REQUIRED",
    "USER_CHOICE_REQUIRED",
    "CANCELLED",
    "USER_CANCELLED",
    "ABORTED_BY_USER",
];

fn matches_anchored_neutral_code(upper_trimmed: &str) -> bool {
    let candidate = upper_trimmed
        .strip_prefix("TOOL CALL BLOCKED:")
        .or_else(|| upper_trimmed.strip_prefix("BLOCKED:"))
        .map_or(upper_trimmed, str::trim_start);
    NEUTRAL_HOST_CODES.iter().any(|code| {
        candidate.strip_prefix(code).is_some_and(|rest| {
            rest.is_empty()
                || rest.starts_with(':')
                || rest.starts_with(char::is_whitespace)
        })
    })
}

/// Classifies a tool result text + `is_error` flag into [`ToolOutcomeClass`].
///
/// Matches ONLY anchored host denial/cancel prefixes or structured JSON `code`
/// fields so arbitrary stderr/file content containing those words can never
/// spoof a neutral outcome.
#[must_use]
pub fn classify_tool_outcome(
    is_error: bool,
    raw_text: &str,
) -> ToolOutcomeClass {
    classify_tool_result("", is_error, raw_text)
}

/// Classify a tool result using both the transport-level error flag and the
/// tool's structured outcome. A read-only tool can execute successfully yet
/// return no usable evidence (for example `web_fetch: { status: "blocked" }`).
pub(super) fn classify_tool_result(
    tool_name: &str,
    is_error: bool,
    raw_text: &str,
) -> ToolOutcomeClass {
    if tool_name == "web_fetch"
        && let Some(outcome) = classify_web_fetch_status(raw_text)
    {
        return if is_error && outcome == ToolOutcomeClass::Success {
            ToolOutcomeClass::Error
        } else {
            outcome
        };
    }
    if !is_error {
        return ToolOutcomeClass::Success;
    }
    let trimmed = raw_text.trim();
    if matches_anchored_neutral_code(&trimmed.to_ascii_uppercase()) {
        return ToolOutcomeClass::Neutral;
    }
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(code) = val.get("code").and_then(serde_json::Value::as_str)
        && NEUTRAL_HOST_CODES
            .contains(&code.trim().to_ascii_uppercase().as_str())
    {
        return ToolOutcomeClass::Neutral;
    }
    ToolOutcomeClass::Error
}

fn classify_web_fetch_status(raw_text: &str) -> Option<ToolOutcomeClass> {
    let value = serde_json::from_str::<serde_json::Value>(raw_text).ok()?;
    let status = value.get("status")?.as_str()?;
    Some(match status {
        "ok" => ToolOutcomeClass::Success,
        "cancelled" => ToolOutcomeClass::Neutral,
        "needs_render"
        | "robots_disallowed"
        | "disabled"
        | "blocked"
        | "unsupported_content_type"
        | "unsupported_encoding"
        | "too_large"
        | "http_error"
        | "timeout"
        | "transport_error" => ToolOutcomeClass::Error,
        _ => return None,
    })
}

/// Structured trip reason emitted when [`CycleGuard`] halts a looping run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CycleTrip {
    IdenticalCallLimit {
        tool_name: String,
        signature: String,
        count: usize,
        limit: usize,
    },
    ConsecutiveAllErrors {
        streak: usize,
        limit: usize,
    },
    AlternatingCycle {
        rounds: usize,
        limit: usize,
        signature_a: String,
        signature_b: String,
    },
    ZeroCommitStall {
        steps: usize,
        limit: usize,
        committed_wal_seq: u64,
    },
}

impl CycleTrip {
    /// Deterministic machine-readable error message (`CYCLE_GUARD_TRIPPED: ...`).
    #[must_use]
    pub fn format_error(&self) -> String {
        match self {
            Self::IdenticalCallLimit {
                tool_name,
                signature,
                count,
                limit,
            } => format!(
                "CYCLE_GUARD_TRIPPED: identical args-only call to `{tool_name}` (sig={}) reached {count}/{limit}",
                &signature[..signature.len().min(12)]
            ),
            Self::ConsecutiveAllErrors { streak, limit } => format!(
                "CYCLE_GUARD_TRIPPED: consecutive all-error turns reached {streak}/{limit}"
            ),
            Self::AlternatingCycle { rounds, limit, .. } => format!(
                "CYCLE_GUARD_TRIPPED: A-B-A-B alternating tool cycle reached {rounds}/{limit} rounds"
            ),
            Self::ZeroCommitStall {
                steps,
                limit,
                committed_wal_seq,
            } => format!(
                "CYCLE_GUARD_TRIPPED: zero-commit stall watchdog tripped after {steps}/{limit} steps at committed_wal_seq={committed_wal_seq}"
            ),
        }
    }
}

/// Stateful per-submission loop guard tracking args-only signatures,
/// consecutive all-error turns, `A-B-A-B` alternating cycles, and
/// `committed_wal_seq` zero-commit stalls.
#[derive(Clone, Debug)]
pub struct CycleGuard {
    thresholds: CycleGuardThresholds,
    call_counts: HashMap<String, usize>,
    turn_signatures: Vec<String>,
    consecutive_all_error_turns: usize,
    last_committed_wal_seq: Option<u64>,
    last_ledger_seq: Option<u64>,
    zero_commit_steps: usize,
    read_evidence: HashSet<String>,
}

impl CycleGuard {
    #[must_use]
    pub fn new(max_turns: usize) -> Self {
        Self::with_thresholds(CycleGuardThresholds::for_max_turns(max_turns))
    }

    #[must_use]
    pub fn with_thresholds(thresholds: CycleGuardThresholds) -> Self {
        Self {
            thresholds,
            call_counts: HashMap::new(),
            turn_signatures: Vec::new(),
            consecutive_all_error_turns: 0,
            last_committed_wal_seq: None,
            last_ledger_seq: None,
            zero_commit_steps: 0,
            read_evidence: HashSet::new(),
        }
    }

    pub const fn seed_wal_seq(&mut self, committed_wal_seq: u64) {
        self.last_committed_wal_seq = Some(committed_wal_seq);
    }

    /// Baseline for a second progress clock, such as the production book.
    pub const fn seed_ledger_seq(&mut self, ledger_seq: u64) {
        self.last_ledger_seq = Some(ledger_seq);
    }

    #[must_use]
    pub const fn thresholds(&self) -> CycleGuardThresholds {
        self.thresholds
    }

    #[must_use]
    pub const fn consecutive_all_error_turns(&self) -> usize {
        self.consecutive_all_error_turns
    }

    #[must_use]
    pub const fn zero_commit_steps(&self) -> usize {
        self.zero_commit_steps
    }

    /// Records one completed tool-executing assistant turn and returns
    /// `Some(CycleTrip)` if any guard threshold is reached.
    pub fn record_turn(
        &mut self,
        calls: &[(String, serde_json::Value)],
        outcomes: &[ToolOutcomeClass],
        committed_wal_seq: Option<u64>,
    ) -> Option<CycleTrip> {
        let aligned: Vec<Option<ToolOutcomeClass>> =
            outcomes.iter().copied().map(Some).collect();
        self.record_turn_aligned(calls, &aligned, committed_wal_seq)
    }

    /// Positionally aligned variant preserving `None` slots when a tool call
    /// has no recorded result, preventing subsequent outcomes from shifting onto
    /// earlier tool calls.
    pub fn record_turn_aligned(
        &mut self,
        calls: &[(String, serde_json::Value)],
        outcomes: &[Option<ToolOutcomeClass>],
        committed_wal_seq: Option<u64>,
    ) -> Option<CycleTrip> {
        self.record_turn_with_ledger(calls, outcomes, committed_wal_seq, None)
    }

    // A new, non-empty read can exempt this turn from the stall counter.
    // Never clear earlier stalls or change the args-only cycle signatures.
    pub(super) fn record_observed_turn(
        &mut self,
        calls: &[(String, serde_json::Value)],
        outcomes: &[Option<ToolOutcomeClass>],
        wal: Option<u64>,
        ledger: Option<u64>,
        evidence: Vec<String>,
    ) -> Option<CycleTrip> {
        let mut fresh = false;
        for digest in evidence {
            fresh |= self.read_evidence.insert(digest);
        }
        self.record_step(calls, outcomes, wal, ledger, fresh)
    }

    /// Same as [`Self::record_turn_aligned`], plus a second monotonic clock.
    /// Either clock moving forward resets the zero-commit stall. A successful
    /// read or directory listing resets neither.
    pub fn record_turn_with_ledger(
        &mut self,
        calls: &[(String, serde_json::Value)],
        outcomes: &[Option<ToolOutcomeClass>],
        committed_wal_seq: Option<u64>,
        ledger_seq: Option<u64>,
    ) -> Option<CycleTrip> {
        self.record_step(calls, outcomes, committed_wal_seq, ledger_seq, false)
    }

    fn record_step(
        &mut self,
        calls: &[(String, serde_json::Value)],
        outcomes: &[Option<ToolOutcomeClass>],
        committed_wal_seq: Option<u64>,
        ledger_seq: Option<u64>,
        fresh_read: bool,
    ) -> Option<CycleTrip> {
        if calls.is_empty() {
            return None;
        }
        let observed: Vec<ToolOutcomeClass> =
            outcomes.iter().copied().flatten().collect();
        let non_neutral: Vec<ToolOutcomeClass> = observed
            .iter()
            .copied()
            .filter(|outcome| *outcome != ToolOutcomeClass::Neutral)
            .collect();
        let all_calls_observed_neutral = observed.len() == calls.len()
            && !observed.is_empty()
            && non_neutral.is_empty();
        if all_calls_observed_neutral {
            return None;
        }

        if !non_neutral.is_empty() {
            let all_errors = non_neutral
                .iter()
                .all(|outcome| *outcome == ToolOutcomeClass::Error);
            if all_errors {
                self.consecutive_all_error_turns =
                    self.consecutive_all_error_turns.saturating_add(1);
                if self.consecutive_all_error_turns
                    >= self.thresholds.consecutive_all_error_limit
                {
                    return Some(CycleTrip::ConsecutiveAllErrors {
                        streak: self.consecutive_all_error_turns,
                        limit: self.thresholds.consecutive_all_error_limit,
                    });
                }
            } else {
                self.consecutive_all_error_turns = 0;
            }
        }

        let mut call_sigs = Vec::with_capacity(calls.len());
        let mut first_identical_trip: Option<CycleTrip> = None;
        for (idx, (tool_name, args)) in calls.iter().enumerate() {
            if outcomes.get(idx).copied().flatten()
                == Some(ToolOutcomeClass::Neutral)
            {
                continue;
            }
            let sig = args_only_call_signature(tool_name, args);
            let count = self.call_counts.entry(sig.clone()).or_insert(0);
            *count = count.saturating_add(1);
            if *count >= self.thresholds.identical_call_limit
                && first_identical_trip.is_none()
            {
                first_identical_trip = Some(CycleTrip::IdenticalCallLimit {
                    tool_name: tool_name.clone(),
                    signature: sig.clone(),
                    count: *count,
                    limit: self.thresholds.identical_call_limit,
                });
            }
            call_sigs.push(sig);
        }
        if let Some(trip) = first_identical_trip {
            return Some(trip);
        }

        if !call_sigs.is_empty() {
            let turn_sig = if call_sigs.len() == 1 {
                call_sigs.swap_remove(0)
            } else {
                sha256_hex(call_sigs.join("|").as_bytes())
            };
            self.turn_signatures.push(turn_sig);
            if let Some((sig_a, sig_b)) = detect_alternating_cycle(
                &self.turn_signatures,
                self.thresholds.alternating_cycle_rounds,
            ) {
                return Some(CycleTrip::AlternatingCycle {
                    rounds: self.thresholds.alternating_cycle_rounds,
                    limit: self.thresholds.alternating_cycle_rounds,
                    signature_a: sig_a,
                    signature_b: sig_b,
                });
            }
        }

        if committed_wal_seq.is_some() || ledger_seq.is_some() {
            let wal_moved = seq_advanced(
                &mut self.last_committed_wal_seq,
                committed_wal_seq,
            );
            let ledger_moved =
                seq_advanced(&mut self.last_ledger_seq, ledger_seq);
            if wal_moved || ledger_moved {
                self.zero_commit_steps = 0;
            } else if !fresh_read {
                self.zero_commit_steps =
                    self.zero_commit_steps.saturating_add(1);
            }
            if self.zero_commit_steps >= self.thresholds.zero_commit_stall_steps
            {
                return Some(CycleTrip::ZeroCommitStall {
                    steps: self.zero_commit_steps,
                    limit: self.thresholds.zero_commit_stall_steps,
                    committed_wal_seq: committed_wal_seq.unwrap_or(0),
                });
            }
        }

        None
    }
}

/// True only when `seq` is strictly newer than the stored baseline.
/// The first observation stores the baseline and is not progress.
const fn seq_advanced(last: &mut Option<u64>, seq: Option<u64>) -> bool {
    let Some(seq) = seq else {
        return false;
    };
    match *last {
        Some(prev) if seq > prev => {
            *last = Some(seq);
            true
        }
        Some(_) => false,
        None => {
            *last = Some(seq);
            false
        }
    }
}

fn detect_alternating_cycle(
    history: &[String],
    required_rounds: usize,
) -> Option<(String, String)> {
    let window = required_rounds.saturating_mul(2);
    if required_rounds < 2 || history.len() < window {
        return None;
    }
    let tail = &history[history.len() - window..];
    let sig_a = &tail[0];
    let sig_b = &tail[1];
    if sig_a == sig_b {
        return None;
    }
    let matches = tail.iter().enumerate().all(|(idx, sig)| {
        if idx % 2 == 0 {
            sig == sig_a
        } else {
            sig == sig_b
        }
    });
    matches.then(|| (sig_a.clone(), sig_b.clone()))
}

#[derive(Default)]
pub(super) struct ObservedTurn {
    pub(super) calls: Vec<(String, serde_json::Value)>,
    pub(super) outcomes: Vec<Option<ToolOutcomeClass>>,
    pub(super) evidence: Vec<String>,
}

pub(super) fn latest_assistant_turn_calls_and_outcomes(
    new_messages: &[AgentMessage],
) -> ObservedTurn {
    let Some(last_assistant_idx) = new_messages
        .iter()
        .rposition(|msg| matches!(msg, AgentMessage::Assistant(_)))
    else {
        return ObservedTurn::default();
    };
    let AgentMessage::Assistant(assistant) = &new_messages[last_assistant_idx]
    else {
        return ObservedTurn::default();
    };
    let mut call_ids = Vec::new();
    let mut calls = Vec::new();
    for block in &assistant.content {
        if let Content::ToolCall(call) = block {
            call_ids.push(call.id.as_str());
            calls.push((call.name.clone(), call.arguments.clone()));
        }
    }
    if calls.is_empty() {
        return ObservedTurn::default();
    }
    let mut evidence = Vec::new();
    let mut outcomes_by_id: HashMap<&str, ToolOutcomeClass> = HashMap::new();
    for msg in &new_messages[last_assistant_idx + 1..] {
        if let AgentMessage::ToolResult(result) = msg {
            let raw = tool_result_plain_text(result);
            let outcome =
                classify_tool_result(&result.tool_name, result.is_error, &raw);
            if call_ids.contains(&result.tool_call_id.as_str())
                && let Some(digest) =
                    read_digest(&result.tool_name, outcome, &raw)
            {
                evidence.push(digest);
            }
            outcomes_by_id.insert(result.tool_call_id.as_str(), outcome);
        }
    }
    let outcomes = call_ids
        .into_iter()
        .map(|id| outcomes_by_id.get(id).copied())
        .collect();
    ObservedTurn {
        calls,
        outcomes,
        evidence,
    }
}

fn read_digest(
    tool: &str,
    outcome: ToolOutcomeClass,
    raw: &str,
) -> Option<String> {
    let text = raw.trim();
    (outcome == ToolOutcomeClass::Success
        && matches!(tool, "read_file" | "grep" | "glob")
        && !matches!(text, "" | "[]" | "{}" | "null")
        && !text.starts_with("no files match")
        && !text.starts_with("no matches"))
    .then(|| sha256_hex(text.as_bytes()))
}

pub(super) fn tool_result_plain_text(result: &ToolResultMessage) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::{
        CycleGuard, CycleGuardThresholds, CycleTrip, ToolOutcomeClass,
        classify_tool_result,
    };

    fn guard() -> CycleGuard {
        CycleGuard::with_thresholds(CycleGuardThresholds {
            max_turns: 24,
            identical_call_limit: 50,
            consecutive_all_error_limit: 50,
            alternating_cycle_rounds: 50,
            zero_commit_stall_steps: 3,
        })
    }

    fn listing(n: u64) -> Vec<(String, serde_json::Value)> {
        vec![("powershell".to_owned(), serde_json::json!({ "n": n }))]
    }

    #[test]
    fn novel_read_results_spare_steps_but_repeats_still_trip() {
        let mut guard = guard();
        guard.seed_wal_seq(0);
        let success = ToolOutcomeClass::Success;
        for (n, text) in ["one", "two", "three", "four", "four", "four", "four"]
            .iter()
            .enumerate()
        {
            let calls =
                [("read_file".to_owned(), serde_json::json!({"offset": n}))];
            let evidence = super::read_digest("read_file", success, text)
                .into_iter()
                .collect();
            let trip = guard.record_observed_turn(
                &calls,
                &[Some(success)],
                Some(0),
                None,
                evidence,
            );
            assert_eq!(
                matches!(trip, Some(CycleTrip::ZeroCommitStall { .. })),
                n == 6
            );
        }
        assert!(
            super::read_digest("glob", success, "no files match **/*")
                .is_none()
        );
        assert!(super::read_digest("grep", success, "  ").is_none());
        assert!(
            super::read_digest("powershell", success, "elapsed: 20").is_none()
        );
        assert!(
            super::read_digest("read_file", ToolOutcomeClass::Error, "denied")
                .is_none()
        );
    }

    #[test]
    fn a_book_write_resets_the_stall_and_a_listing_does_not() {
        let mut guard = guard();
        guard.seed_wal_seq(0);
        guard.seed_ledger_seq(0);
        let ok = [Some(ToolOutcomeClass::Success)];
        assert!(
            guard
                .record_turn_with_ledger(&listing(1), &ok, Some(0), Some(0))
                .is_none()
        );
        assert!(
            guard
                .record_turn_with_ledger(&listing(2), &ok, Some(0), Some(0))
                .is_none()
        );
        assert!(
            guard
                .record_turn_with_ledger(&listing(3), &ok, Some(0), Some(1))
                .is_none()
        );
        assert_eq!(guard.zero_commit_steps(), 0);
        assert!(
            guard
                .record_turn_with_ledger(&listing(4), &ok, Some(0), Some(1))
                .is_none()
        );
        assert!(
            guard
                .record_turn_with_ledger(&listing(5), &ok, Some(0), Some(1))
                .is_none()
        );
        let trip =
            guard.record_turn_with_ledger(&listing(6), &ok, Some(0), Some(1));
        assert!(matches!(trip, Some(CycleTrip::ZeroCommitStall { .. })));
    }

    #[test]
    fn web_fetch_failure_envelopes_are_no_progress_not_tool_success() {
        assert_eq!(
            classify_tool_result(
                "web_fetch",
                false,
                r#"{"status":"blocked","reason":"private_address"}"#,
            ),
            ToolOutcomeClass::Error,
        );
        assert_eq!(
            classify_tool_result(
                "web_fetch",
                false,
                r#"{"status":"needs_render","reason":"empty_app_root"}"#,
            ),
            ToolOutcomeClass::Error,
        );
        assert_eq!(
            classify_tool_result(
                "web_fetch",
                false,
                r#"{"status":"ok","content":"page text"}"#,
            ),
            ToolOutcomeClass::Success,
        );
        assert_eq!(
            classify_tool_result(
                "web_fetch",
                false,
                r#"{"status":"cancelled"}"#,
            ),
            ToolOutcomeClass::Neutral,
        );
        assert_eq!(
            classify_tool_result(
                "web_fetch",
                true,
                r#"{"status":"ok","content":"page text"}"#,
            ),
            ToolOutcomeClass::Error,
        );
        // Unknown structured statuses remain forward-compatible.
        assert_eq!(
            classify_tool_result(
                "web_fetch",
                false,
                r#"{"status":"future_status"}"#,
            ),
            ToolOutcomeClass::Success,
        );
    }
}
