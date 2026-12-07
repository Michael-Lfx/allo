//! Coding harness for Allo: completion policy on the shared agent engine.
//!
//! Owns coding-session **policy**: profile, constitution, tool advertising,
//! progress/verify/explore hard stops, todo continuation, edit converge,
//! compact preferences, and Edit/Bash boundary hints. The generic turn loop
//! stays in `nomi-agent`; install a [`CodingHarness`] when `task_profile=coding`.
//!
//! Completion model is Vetta-inspired (continuation budget + todo nudge +
//! no-progress hard stops). Edit UX prefers anchor `line:hash` edits over
//! Codex ApplyPatch (which is hidden in coding mode).

pub mod bash_hints;
pub mod continuation;
pub mod edit_converge;
pub mod edit_hints;
pub mod env;
pub mod failure;
pub mod finalize;
pub mod harness;
pub mod metrics;
pub mod patch;
pub mod plan_artifact;
pub mod profile;
pub mod progress;
pub mod prompt;
pub mod read_repeat;
pub mod todo_continuation;
pub mod tools;
pub mod verify;
pub mod working_set;

pub use bash_hints::{BOUNDARY_PREFIX, format_write_root_rejection, wrap_boundary_error};
pub use continuation::{ContinuationBudget, DEFAULT_MAX_SYSTEM_CONTINUATIONS};
pub use edit_converge::{
    CODING_EDIT_CONVERGE_NUDGE, CODING_EDIT_HARD_STOP, EditConvergeAction, EditFailureTracker,
};
pub use edit_hints::{EditFailureKind, append_edit_recovery_hint, infer_edit_failure_kind};
pub use env::{CodingEnvContext, format_env_context};
pub use finalize::{
    FRIENDLY_FINALIZE_FALLBACK, finalize_reply_or_fallback, forced_finalize_instruction,
    forced_finalize_instruction_for_plan, forced_finalize_plan_sync_instruction,
    sanitize_user_facing_reply,
};
pub use harness::{
    CodingConfig, CodingHarness, CompactPolicyOverrides, FinishDecision, FinishGateFacts,
    FinishReason, NudgeMeta, ToolCallOutcome, ToolSuccessFlags, ToolTurnNudge, VerificationMode,
    finish_decision_label,
};
pub use patch::{
    PatchFileOp, PatchHunk, PatchParseError, ParsedPatch, looks_like_freeform_patch,
    parse_freeform_patch,
};
pub use profile::TaskProfile;
pub use progress::{
    CODING_EXPLORE_BUDGET_NUDGE, CODING_EXPLORE_HARD_STOP, CODING_EXPLORE_NUDGE,
    CODING_LIFETIME_RECON_HARD_STOP, CODING_LIFETIME_RECON_NUDGE, CODING_PLAN_HARD_STOP,
    CODING_PLAN_TIMEOUT_NUDGE, CODING_SERIAL_RECON_HARD_STOP, CODING_SERIAL_RECON_NUDGE,
    CODING_STALE_PLAN_NUDGE, CODING_VERIFY_NUDGE, PLAN_STALE_MUTATION_THRESHOLD,
    CodingProgressAction, CodingProgressGuard, ExploreBudgetKind, ProgressObserveParams,
    explore_budget_kind_label, explore_budget_nudge_text, explore_hard_stop_text, is_explore_tool,
    is_recon_tool, progress_action_label,
};
pub use failure::{ToolFailureClass, failure_nudge, failure_nudge_if_useful, skip_failure_nudge};
pub use metrics::{
    HarnessKpi, HarnessKpiCounters, HarnessProfilerSnapshot, HarnessProgressCounters,
};
pub use plan_artifact::PlanArtifact;
pub use prompt::{
    CODING_SYSTEM_PREFIX_MARKER, DEFAULT_ASSISTANT_NAME, PRODUCT_CHANNEL_ENV,
    assistant_name_for_channel, assistant_name_from_env, coding_intro, coding_intro_for,
    coding_overlay_instructions, coding_turn_tail, office_intro, office_intro_for,
    office_overlay_instructions, resolved_assistant_name,
};
pub use read_repeat::{
    CODING_READ_REPEAT_HARD_STOP, CODING_READ_REPEAT_NUDGE, CODING_UNCHANGED_STUB_NUDGE,
    ReadRepeatAction, ReadRepeatTracker, normalize_read_path,
};
pub use todo_continuation::{
    PlanSnapshot, PlanStepView, TodoContinuationMode, TodoContinuationTracker,
    parse_plan_update_content,
};
pub use tools::advertise_tool;
pub use verify::{
    is_isolated_subagent_tool, is_mutating_tool, is_side_effect_tool, looks_like_progress_command,
    looks_like_verification_command, shell_command_from_input,
};
pub use working_set::{LineSpan, WorkingSet, WorkingSetEntry};
