//! Generation/scope lifecycle guard and deterministic S01–S12 collection
//! ownership state machine for the team collaboration canvas.

use super::scene::{TeamCanvasScene, TeamVisibilityScope};

/// Outcome of applying an incoming host scene update onto a live canvas view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneApplyOutcome {
    /// Applied an authorized scene within the same visibility scope.
    AppliedSameScope,
    /// Visibility scope changed; cleared prior selection/detail and installed
    /// the new scene.
    AppliedScopeSwitched,
    /// Scope was hidden or revoked; cleared all displayed state immediately.
    ClearedHidden,
    /// Rejected an older or out-of-order generation for the active scope so
    /// late snapshots cannot resurrect closed/revoked details.
    RejectedStaleGeneration,
}

/// Tracks the active visibility scope and highest applied generation for one
/// canvas instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneLifecycleGuard {
    active_scope: Option<TeamVisibilityScope>,
    applied_generation: u64,
    active: bool,
}

impl SceneLifecycleGuard {
    #[must_use]
    pub const fn active_scope(&self) -> Option<&TeamVisibilityScope> {
        self.active_scope.as_ref()
    }

    #[must_use]
    pub const fn applied_generation(&self) -> u64 {
        self.applied_generation
    }

    /// Evaluates whether an incoming `scene` may be installed.
    ///
    /// - If `scene.hidden` is true (revocation/hidden target), immediately
    ///   clears the active scope if it matches or replaces it, returning
    ///   `ClearedHidden`.
    /// - Within the same `TeamVisibilityScope`, strictly rejects any
    ///   `scene.generation < self.applied_generation` (stale out-of-order).
    /// - Across different scopes (including `A -> B -> A` with bumped
    ///   `access_epoch`), resets generation tracking and signals
    ///   `AppliedScopeSwitched`.
    pub fn accept_scene(
        &mut self,
        scene: &TeamCanvasScene,
    ) -> SceneApplyOutcome {
        let same_scope = self.active_scope.as_ref() == Some(&scene.visibility);
        if same_scope
            && self.active
            && scene.generation < self.applied_generation
        {
            return SceneApplyOutcome::RejectedStaleGeneration;
        }
        if scene.hidden {
            self.active_scope = Some(scene.visibility.clone());
            self.applied_generation = scene.generation;
            self.active = true;
            return SceneApplyOutcome::ClearedHidden;
        }
        let outcome = if same_scope && self.active {
            SceneApplyOutcome::AppliedSameScope
        } else {
            SceneApplyOutcome::AppliedScopeSwitched
        };
        self.active_scope = Some(scene.visibility.clone());
        self.applied_generation = scene.generation;
        self.active = true;
        outcome
    }

    /// Explicitly revokes/clears the current scope (e.g. host sign-out or
    /// permission revocation).
    pub fn revoke(&mut self) {
        self.active_scope = None;
        self.applied_generation = 0;
        self.active = false;
    }
}

/// Authoritative collection ownership state machine (`18 §2`, `19 §4` S01–S12).
///
/// Proves that a late non-owner callback never clears a newer in-flight owner
/// and structural dirty marks coalesce without losing updates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotOwnerState {
    pub in_flight_owner: Option<u64>,
    pub pending_dirty_gen: Option<u64>,
    pub visible_gen: Option<u64>,
    pub started: Vec<u64>,
    pub applied: Vec<u64>,
}

/// Deterministic event vocabulary matching `19-FIXTURES-AND-GATES.md` §4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerLifecycleOp {
    Start(u64),
    Dirty(u64),
    Telemetry,
    Finish(u64),
    Fail(u64),
    Switch(u64),
    Revoke,
    Close,
}

impl SnapshotOwnerState {
    pub fn apply(&mut self, op: OwnerLifecycleOp) {
        match op {
            OwnerLifecycleOp::Start(gen_id) => {
                self.start_owner(gen_id);
            }
            OwnerLifecycleOp::Dirty(gen_id) => {
                if self.in_flight_owner.is_none() {
                    self.start_owner(gen_id);
                } else {
                    self.pending_dirty_gen = Some(gen_id);
                }
            }
            OwnerLifecycleOp::Telemetry => {}
            OwnerLifecycleOp::Switch(gen_id) => {
                self.in_flight_owner = None;
                self.pending_dirty_gen = None;
                self.visible_gen = None;
                self.start_owner(gen_id);
            }
            OwnerLifecycleOp::Revoke | OwnerLifecycleOp::Close => {
                self.in_flight_owner = None;
                self.pending_dirty_gen = None;
                self.visible_gen = None;
            }
            OwnerLifecycleOp::Finish(gen_id) => {
                if self.in_flight_owner != Some(gen_id) {
                    return;
                }
                self.in_flight_owner = None;
                if let Some(next) = self.pending_dirty_gen.take() {
                    self.start_owner(next);
                } else {
                    self.visible_gen = Some(gen_id);
                    self.applied.push(gen_id);
                }
            }
            OwnerLifecycleOp::Fail(gen_id) => {
                if self.in_flight_owner != Some(gen_id) {
                    return;
                }
                self.in_flight_owner = None;
                if let Some(next) = self.pending_dirty_gen.take() {
                    self.start_owner(next);
                }
            }
        }
    }

    fn start_owner(&mut self, gen_id: u64) {
        self.in_flight_owner = Some(gen_id);
        self.started.push(gen_id);
    }
}
