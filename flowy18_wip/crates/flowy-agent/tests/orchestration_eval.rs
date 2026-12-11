//! 15-scenario offline `FakeModel` behavioral orchestration evaluation suite.
//!
//! Exercises 100% real `AgentHandle`, Router/Worker dispatch, SQLite WAL
//! `work_queue` / `mutation_wal` / `verify_reports` / `rollback_plans`,
//! `PreToolHook`, `skill_guard`, `readonly_shell_fence`, `path_guard`,
//! `CycleGuard`, disambiguation cards, and host-only undo against deterministic
//! local mock providers.

mod common;

#[path = "orchestration_eval/cards_and_lifecycle.rs"]
mod cards_and_lifecycle;
#[path = "orchestration_eval/fastlane_and_workspace.rs"]
mod fastlane_and_workspace;
#[path = "orchestration_eval/harness.rs"]
mod harness;
#[path = "orchestration_eval/safety_and_rollback.rs"]
mod safety_and_rollback;
