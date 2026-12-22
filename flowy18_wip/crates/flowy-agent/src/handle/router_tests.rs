//! White-box Router / Worker unit tests that exercise crate-internal state
//! or `#[cfg(test)]` fault-injection hooks (`handle.inner`, `super::router::*`,
//! `super::work_events::*`, `crate::index::*`).
//!
//! Pure public-API black-box integration tests live in `crates/flowy-agent/tests/router_*.rs`.

#[path = "../../tests/common/mod.rs"]
pub mod common;

// Re-bind sibling `handle::*` items accessed via `super::...` in the split
// submodules so the test bodies stay verbatim with zero visibility widening.
use super::{
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    guards, observer, queue, router, target_scope,
    validate_bound_workspace_dir, work, work_events,
};

mod delivery_preflight;
mod disambiguation_and_revisions;
mod dispatch_and_review_guards;
mod dispatch_receipts;
mod fault_injection_and_isolation;
mod fix04_dispatch_preflight_scope;
mod origin_attribution_and_workspace;
mod qinghe_e2e_and_coupling;
mod stage_durability_and_recovery;
mod submissions_vision_and_followups;
mod timeline_projection_and_restore;
mod worker_write_fence;
