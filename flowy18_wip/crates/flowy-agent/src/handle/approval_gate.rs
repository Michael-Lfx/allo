//! Owned tool-approval sub-state for `HostState`.
//!
//! Encapsulates the four leaf approval mutexes (`approved_tool_calls`,
//! `pending_provider_approvals`, `denied_tool_turns`,
//! `irreversible_write_bypasses`) behind single-owner operations that acquire
//! at most one leaf mutex at a time via `super::lock`, preserving thread-local
//! lock instrumentation and the global lock order.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use super::lock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProviderApprovalBinding {
    pub(super) provider_id: String,
    pub(super) registration_id: u64,
    pub(super) tool_name: String,
    pub(super) tool_fingerprint: String,
    pub(super) cwd_key: String,
    pub(super) active_skill_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ApprovedToolGrant {
    pub(super) tool_name: String,
    pub(super) args_hash: String,
    pub(super) provider_binding: Option<ProviderApprovalBinding>,
}

impl ApprovedToolGrant {
    pub(super) const fn host(tool_name: String, args_hash: String) -> Self {
        Self {
            tool_name,
            args_hash,
            provider_binding: None,
        }
    }

    pub(super) const fn provider(
        tool_name: String,
        args_hash: String,
        binding: ProviderApprovalBinding,
    ) -> Self {
        Self {
            tool_name,
            args_hash,
            provider_binding: Some(binding),
        }
    }
}

/// How `rollback_card_resume` restores `denied_tool_turns` when resume fails.
pub(super) enum DenialRollback {
    Unchanged,
    Restore(Option<String>),
}

/// Policy controlling which approval maps are cleared at a turn boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TurnBoundaryPolicy {
    pub(super) clear_denials: bool,
    pub(super) preserve_pending_approvals: bool,
}

/// Policy controlling which approval maps are preserved or cleared before a
/// turn starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TurnStartPolicy {
    pub(super) preserve_turn_denial: bool,
    pub(super) preserve_tool_approval: bool,
    pub(super) clear_pending_approvals: bool,
}

/// Single-owner container for per-session pre-tool approval grants, live
/// provider approval bindings, and turn-scoped `UserDenied` anti-bypass guards.
///
/// Every method acquires at most one internal leaf mutex at a time so nested
/// locking across the three maps is impossible.
pub(super) struct ApprovalGate {
    /// One-shot pre-tool approval grants pinned to exact invocation + live
    /// provider identity per session, consumed upon execution.
    approved_tool_calls: Mutex<HashMap<String, Vec<ApprovedToolGrant>>>,
    /// In-memory live binding recorded when a provider `PreToolDecision::Ask`
    /// parks `PendingCard::ToolApproval`, keyed by `(session_id, args_hash)`.
    /// Cleared on provider swap/unregister, turn settle, and process restart.
    pending_provider_approvals:
        Mutex<HashMap<(String, String), ProviderApprovalBinding>>,
    /// Turn-scoped `UserDenied` anti-bypass guard per session; cleared once the
    /// resumed denial turn completes or a brand-new user turn starts.
    denied_tool_turns: Mutex<HashMap<String, String>>,
    /// One-shot target keys armed strictly when `PreToolHook` consumes an
    /// approved `ActionReversibility::IrreversibleLocal` grant for a file
    /// exceeding the CAS rollback reserve; consumed once by `mutation_guard`
    /// and cleared at every turn boundary or session teardown.
    irreversible_write_bypasses: Mutex<HashMap<String, Vec<String>>>,
}

impl ApprovalGate {
    pub(super) fn new() -> Self {
        Self {
            approved_tool_calls: Mutex::new(HashMap::new()),
            pending_provider_approvals: Mutex::new(HashMap::new()),
            denied_tool_turns: Mutex::new(HashMap::new()),
            irreversible_write_bypasses: Mutex::new(HashMap::new()),
        }
    }

    /// Clear all approval state across every session (used on sign-out and
    /// service/account switch so prior permits never auto-revive).
    pub(super) fn clear_all(&self) {
        lock(&self.approved_tool_calls).clear();
        lock(&self.denied_tool_turns).clear();
        lock(&self.pending_provider_approvals).clear();
        lock(&self.irreversible_write_bypasses).clear();
    }

    /// Clear all approval state for a single deleted session.
    pub(super) fn clear_session(&self, session_id: &str) {
        lock(&self.approved_tool_calls).remove(session_id);
        lock(&self.denied_tool_turns).remove(session_id);
        lock(&self.pending_provider_approvals)
            .retain(|(sid, _), _| sid != session_id);
        lock(&self.irreversible_write_bypasses).remove(session_id);
    }

    /// Clear all approval state for a root session and all of its child sessions.
    pub(super) fn clear_sessions(&self, root_id: &str, child_ids: &[String]) {
        {
            let mut grants = lock(&self.approved_tool_calls);
            grants.remove(root_id);
            for cid in child_ids {
                grants.remove(cid);
            }
        }
        {
            let mut denials = lock(&self.denied_tool_turns);
            denials.remove(root_id);
            for cid in child_ids {
                denials.remove(cid);
            }
        }
        lock(&self.pending_provider_approvals)
            .retain(|(sid, _), _| sid != root_id && !child_ids.contains(sid));
        {
            let mut bypasses = lock(&self.irreversible_write_bypasses);
            bypasses.remove(root_id);
            for cid in child_ids {
                bypasses.remove(cid);
            }
        }
    }

    /// Revoke only ephemeral one-shot grants and irreversible-write bypasses
    /// for a root session and its child Workers when tightening back to `Auto`.
    /// Preserves `denied_tool_turns` and `pending_provider_approvals`.
    pub(super) fn revoke_ephemeral_grants(
        &self,
        root_id: &str,
        child_ids: &[String],
    ) {
        {
            let mut grants = lock(&self.approved_tool_calls);
            grants.remove(root_id);
            for cid in child_ids {
                grants.remove(cid);
            }
        }
        {
            let mut bypasses = lock(&self.irreversible_write_bypasses);
            bypasses.remove(root_id);
            for cid in child_ids {
                bypasses.remove(cid);
            }
        }
    }

    /// Expire unconsumed one-shot grants at every turn boundary, and clear
    /// turn-scoped denials (plus pending provider bindings unless waiting for
    /// user input) according to `policy`.
    pub(super) fn clear_on_turn_boundary(
        &self,
        session_id: &str,
        policy: TurnBoundaryPolicy,
    ) {
        if policy.clear_denials {
            lock(&self.denied_tool_turns).remove(session_id);
            if !policy.preserve_pending_approvals {
                lock(&self.pending_provider_approvals)
                    .retain(|(sid, _), _| sid != session_id);
            }
        }
        lock(&self.approved_tool_calls).remove(session_id);
        lock(&self.irreversible_write_bypasses).remove(session_id);
    }

    /// Reset stale approval state before a new turn begins unless `policy`
    /// explicitly carries forward the denial or tool grant.
    pub(super) fn prepare_for_turn_start(
        &self,
        session_id: &str,
        policy: TurnStartPolicy,
    ) {
        if !policy.preserve_turn_denial {
            lock(&self.denied_tool_turns).remove(session_id);
        }
        if !policy.preserve_tool_approval {
            lock(&self.approved_tool_calls).remove(session_id);
            if policy.clear_pending_approvals {
                lock(&self.pending_provider_approvals)
                    .retain(|(sid, _), _| sid != session_id);
            }
        }
        lock(&self.irreversible_write_bypasses).remove(session_id);
    }

    /// Invalidate live pending provider approvals bound to a replaced provider
    /// registration.
    pub(super) fn invalidate_provider_registration(
        &self,
        registration_id: u64,
    ) {
        self.invalidate_provider_registrations(&[registration_id]);
    }

    /// Invalidate live pending provider approvals bound to any removed provider
    /// registration.
    pub(super) fn invalidate_provider_registrations(
        &self,
        removed_ids: &[u64],
    ) {
        lock(&self.pending_provider_approvals).retain(|_, binding| {
            !removed_ids.contains(&binding.registration_id)
        });
    }

    /// Atomically match and consume one one-shot approval grant for the exact
    /// `(tool_name, args_hash, provider_binding)` invocation.
    pub(super) fn consume_matching_grant(
        &self,
        session_id: &str,
        tool_name: &str,
        args_hash: &str,
        provider_binding: Option<&ProviderApprovalBinding>,
    ) -> bool {
        let mut grants = lock(&self.approved_tool_calls);
        if let Some(list) = grants.get_mut(session_id)
            && let Some(pos) = list.iter().position(|grant| {
                grant.tool_name == tool_name
                    && grant.args_hash == args_hash
                    && grant.provider_binding.as_ref() == provider_binding
            })
        {
            list.remove(pos);
            if list.is_empty() {
                grants.remove(session_id);
            }
            true
        } else {
            false
        }
    }

    pub(super) fn record_pending_provider_approval(
        &self,
        session_id: &str,
        args_hash: String,
        binding: ProviderApprovalBinding,
    ) {
        lock(&self.pending_provider_approvals)
            .insert((session_id.to_owned(), args_hash), binding);
    }

    pub(super) fn pending_provider_approval(
        &self,
        session_id: &str,
        args_hash: &str,
    ) -> Option<ProviderApprovalBinding> {
        lock(&self.pending_provider_approvals)
            .get(&(session_id.to_owned(), args_hash.to_owned()))
            .cloned()
    }

    pub(super) fn take_pending_provider_approval(
        &self,
        session_id: &str,
        args_hash: &str,
    ) -> Option<ProviderApprovalBinding> {
        lock(&self.pending_provider_approvals)
            .remove(&(session_id.to_owned(), args_hash.to_owned()))
    }

    pub(super) fn grant_tool_call(
        &self,
        session_id: &str,
        grant: ApprovedToolGrant,
    ) {
        lock(&self.approved_tool_calls)
            .entry(session_id.to_owned())
            .or_default()
            .push(grant);
    }

    /// Arm a one-shot CAS-backup bypass for one explicitly approved
    /// `ActionReversibility::IrreversibleLocal` write target.
    pub(super) fn grant_irreversible_write_bypass(
        &self,
        session_id: &str,
        target_key: String,
    ) {
        lock(&self.irreversible_write_bypasses)
            .entry(session_id.to_owned())
            .or_default()
            .push(target_key);
    }

    /// Drop any unconsumed irreversible-write bypasses for `session_id` before
    /// the next sequential tool call executes so a prior call that failed
    /// before `mutation_guard` cannot leave a stale bypass behind.
    pub(super) fn clear_irreversible_write_bypasses(&self, session_id: &str) {
        lock(&self.irreversible_write_bypasses).remove(session_id);
    }

    /// Atomically consume one armed irreversible-write bypass matching the
    /// exact normalized target key for `session_id`.
    pub(super) fn consume_irreversible_write_bypass(
        &self,
        session_id: &str,
        target_key: &str,
    ) -> bool {
        let mut bypasses = lock(&self.irreversible_write_bypasses);
        if let Some(list) = bypasses.get_mut(session_id)
            && let Some(pos) = list.iter().position(|k| k == target_key)
        {
            list.remove(pos);
            if list.is_empty() {
                bypasses.remove(session_id);
            }
            true
        } else {
            false
        }
    }

    /// Filter active grants for `session_id` against live provider provenance
    /// and return the deduplicated sorted list of tool names to pre-activate.
    pub(super) fn retain_verified_grants_and_preactivate(
        &self,
        session_id: &str,
        mut keep: impl FnMut(&ApprovedToolGrant) -> bool,
    ) -> Vec<String> {
        let pre_activated = {
            let mut grants_guard = lock(&self.approved_tool_calls);
            let Some(grants) = grants_guard.get_mut(session_id) else {
                return Vec::new();
            };
            grants.retain(|grant| keep(grant));
            let pre_activated: BTreeSet<String> =
                grants.iter().map(|grant| grant.tool_name.clone()).collect();
            if grants.is_empty() {
                grants_guard.remove(session_id);
            }
            drop(grants_guard);
            pre_activated
        };
        pre_activated.into_iter().collect()
    }

    pub(super) fn denied_turn_reason(
        &self,
        session_id: &str,
    ) -> Option<String> {
        lock(&self.denied_tool_turns).get(session_id).cloned()
    }

    pub(super) fn record_denied_turn(
        &self,
        session_id: &str,
        reason: String,
    ) -> Option<String> {
        lock(&self.denied_tool_turns).insert(session_id.to_owned(), reason)
    }

    /// Roll back in-memory approval mutations when card-resolution dispatch
    /// fails before the resumed turn starts.
    pub(super) fn rollback_card_resume(
        &self,
        session_id: &str,
        grant: Option<&ApprovedToolGrant>,
        restored_pending: Option<(String, String, ProviderApprovalBinding)>,
        denial_rollback: DenialRollback,
    ) {
        if let Some(grant) = grant {
            let mut grants = lock(&self.approved_tool_calls);
            if let Some(list) = grants.get_mut(session_id) {
                if let Some(pos) = list.iter().rposition(|g| g == grant) {
                    list.remove(pos);
                }
                if list.is_empty() {
                    grants.remove(session_id);
                }
            }
        }
        if let Some((sid, hash, binding)) = restored_pending {
            lock(&self.pending_provider_approvals).insert((sid, hash), binding);
        }
        if let DenialRollback::Restore(prev) = denial_rollback {
            let mut denials = lock(&self.denied_tool_turns);
            if let Some(old) = prev {
                denials.insert(session_id.to_owned(), old);
            } else {
                denials.remove(session_id);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn has_grants(&self, session_id: &str) -> bool {
        lock(&self.approved_tool_calls)
            .get(session_id)
            .is_some_and(|list| !list.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ApprovalGate, ApprovedToolGrant, DenialRollback,
        ProviderApprovalBinding, TurnBoundaryPolicy, TurnStartPolicy,
    };

    fn sample_binding(reg_id: u64, tool: &str) -> ProviderApprovalBinding {
        ProviderApprovalBinding {
            provider_id: format!("prov-{reg_id}"),
            registration_id: reg_id,
            tool_name: tool.to_owned(),
            tool_fingerprint: format!("fp-{reg_id}-{tool}"),
            cwd_key: "/workspace/a".to_owned(),
            active_skill_ids: Vec::new(),
        }
    }

    #[test]
    fn clear_session_and_clear_sessions_isolate_unrelated_sessions() {
        let gate = ApprovalGate::new();
        let b1 = sample_binding(1, "ext_run");
        let b2 = sample_binding(2, "ext_run");
        let b3 = sample_binding(3, "ext_run");

        for (sid, b) in [("root", b1), ("child-1", b2), ("other", b3)] {
            gate.grant_tool_call(
                sid,
                ApprovedToolGrant::host("bash".into(), format!("h-{sid}")),
            );
            gate.record_pending_provider_approval(sid, format!("p-{sid}"), b);
            gate.record_denied_turn(sid, format!("denied-{sid}"));
        }

        gate.clear_session("child-1");
        assert!(!gate.has_grants("child-1"));
        assert!(
            gate.pending_provider_approval("child-1", "p-child-1")
                .is_none()
        );
        assert!(gate.denied_turn_reason("child-1").is_none());
        assert!(gate.has_grants("root"));
        assert!(gate.has_grants("other"));

        gate.grant_tool_call(
            "child-2",
            ApprovedToolGrant::host("bash".into(), "h-child-2".into()),
        );
        gate.record_pending_provider_approval(
            "child-2",
            "p-child-2".into(),
            sample_binding(4, "ext_run"),
        );
        gate.record_denied_turn("child-2", "denied-child-2".into());

        gate.clear_sessions("root", &["child-2".to_owned()]);
        for cleared in ["root", "child-2"] {
            assert!(!gate.has_grants(cleared));
            assert!(
                gate.pending_provider_approval(
                    cleared,
                    &format!("p-{cleared}")
                )
                .is_none()
            );
            assert!(gate.denied_turn_reason(cleared).is_none());
        }
        assert!(gate.has_grants("other"));
        assert!(gate.pending_provider_approval("other", "p-other").is_some());
        assert_eq!(
            gate.denied_turn_reason("other").as_deref(),
            Some("denied-other")
        );
    }

    #[test]
    fn provider_registration_invalidation_only_drops_matching_registrations() {
        let gate = ApprovalGate::new();
        gate.record_pending_provider_approval(
            "s1",
            "h1".into(),
            sample_binding(10, "ext_a"),
        );
        gate.record_pending_provider_approval(
            "s1",
            "h2".into(),
            sample_binding(20, "ext_b"),
        );
        gate.record_pending_provider_approval(
            "s2",
            "h3".into(),
            sample_binding(30, "ext_c"),
        );

        gate.invalidate_provider_registration(10);
        assert!(gate.pending_provider_approval("s1", "h1").is_none());
        assert!(gate.pending_provider_approval("s1", "h2").is_some());
        assert!(gate.pending_provider_approval("s2", "h3").is_some());

        gate.invalidate_provider_registrations(&[20, 99]);
        assert!(gate.pending_provider_approval("s1", "h2").is_none());
        assert!(gate.pending_provider_approval("s2", "h3").is_some());
    }

    #[test]
    fn consume_matching_grant_is_one_shot_and_rejects_mismatches() {
        let gate = ApprovalGate::new();
        let binding = sample_binding(7, "ext_write");
        let wrong_binding = sample_binding(8, "ext_write");
        gate.grant_tool_call(
            "s1",
            ApprovedToolGrant::provider(
                "ext_write".into(),
                "hash-exact".into(),
                binding.clone(),
            ),
        );

        // Hostile mismatches must not consume the grant.
        assert!(!gate.consume_matching_grant(
            "s2",
            "ext_write",
            "hash-exact",
            Some(&binding)
        ));
        assert!(!gate.consume_matching_grant(
            "s1",
            "other_tool",
            "hash-exact",
            Some(&binding)
        ));
        assert!(!gate.consume_matching_grant(
            "s1",
            "ext_write",
            "hash-wrong",
            Some(&binding)
        ));
        assert!(!gate.consume_matching_grant(
            "s1",
            "ext_write",
            "hash-exact",
            None
        ));
        assert!(!gate.consume_matching_grant(
            "s1",
            "ext_write",
            "hash-exact",
            Some(&wrong_binding)
        ));
        assert!(gate.has_grants("s1"));

        // Exact match consumes once and empties the session bucket.
        assert!(gate.consume_matching_grant(
            "s1",
            "ext_write",
            "hash-exact",
            Some(&binding)
        ));
        assert!(!gate.has_grants("s1"));
        assert!(!gate.consume_matching_grant(
            "s1",
            "ext_write",
            "hash-exact",
            Some(&binding)
        ));
    }

    #[test]
    fn rollback_card_resume_restores_grant_pending_binding_and_prior_denial() {
        let gate = ApprovalGate::new();
        let binding = sample_binding(5, "ext_deploy");
        let grant_keep = ApprovedToolGrant::host("bash".into(), "keep".into());
        let grant_roll = ApprovedToolGrant::provider(
            "ext_deploy".into(),
            "h-roll".into(),
            binding.clone(),
        );
        gate.grant_tool_call("s1", grant_keep);
        gate.grant_tool_call("s1", grant_roll.clone());
        let prev = gate.record_denied_turn("s1", "new-denial".into());
        assert!(prev.is_none());

        gate.rollback_card_resume(
            "s1",
            Some(&grant_roll),
            Some(("s1".into(), "h-roll".into(), binding.clone())),
            DenialRollback::Restore(prev),
        );
        assert!(gate.has_grants("s1"));
        assert!(!gate.consume_matching_grant(
            "s1",
            "ext_deploy",
            "h-roll",
            Some(&binding)
        ));
        assert!(gate.consume_matching_grant("s1", "bash", "keep", None));
        assert_eq!(
            gate.take_pending_provider_approval("s1", "h-roll"),
            Some(binding)
        );
        assert!(gate.denied_turn_reason("s1").is_none());

        // Restoring a non-empty previous denial preserves the prior reason,
        // while `Unchanged` leaves current denial untouched.
        gate.record_denied_turn("s1", "original".into());
        let replaced = gate.record_denied_turn("s1", "override".into());
        gate.rollback_card_resume(
            "s1",
            None,
            None,
            DenialRollback::Restore(replaced),
        );
        assert_eq!(gate.denied_turn_reason("s1").as_deref(), Some("original"));
        gate.rollback_card_resume("s1", None, None, DenialRollback::Unchanged);
        assert_eq!(gate.denied_turn_reason("s1").as_deref(), Some("original"));
    }

    #[test]
    fn turn_boundary_and_start_policies_and_grant_filtering_preserve_invariants()
     {
        let gate = ApprovalGate::new();
        let live_binding = sample_binding(1, "ext_ok");
        let stale_binding = sample_binding(2, "ext_stale");
        gate.grant_tool_call(
            "s1",
            ApprovedToolGrant::provider(
                "ext_ok".into(),
                "h1".into(),
                live_binding.clone(),
            ),
        );
        gate.grant_tool_call(
            "s1",
            ApprovedToolGrant::provider(
                "ext_stale".into(),
                "h2".into(),
                stale_binding,
            ),
        );
        let pre = gate.retain_verified_grants_and_preactivate("s1", |g| {
            g.provider_binding
                .as_ref()
                .is_none_or(|b| b.registration_id == 1)
        });
        assert_eq!(pre, vec!["ext_ok".to_owned()]);
        assert!(gate.has_grants("s1"));

        gate.record_pending_provider_approval("s1", "p1".into(), live_binding);
        gate.record_denied_turn("s1", "stop".into());
        // WaitingForUser preserves pending provider approval while clearing grant & denial.
        gate.clear_on_turn_boundary(
            "s1",
            TurnBoundaryPolicy {
                clear_denials: true,
                preserve_pending_approvals: true,
            },
        );
        assert!(!gate.has_grants("s1"));
        assert!(gate.denied_turn_reason("s1").is_none());
        assert!(gate.pending_provider_approval("s1", "p1").is_some());

        // Turn start without preserve clears pending when requested.
        gate.prepare_for_turn_start(
            "s1",
            TurnStartPolicy {
                preserve_turn_denial: false,
                preserve_tool_approval: false,
                clear_pending_approvals: true,
            },
        );
        assert!(gate.pending_provider_approval("s1", "p1").is_none());
    }

    #[test]
    fn irreversible_write_bypass_is_one_shot_and_cleared_on_boundaries() {
        let gate = ApprovalGate::new();
        gate.grant_irreversible_write_bypass("s1", "/ws/huge.bin".into());
        assert!(!gate.consume_irreversible_write_bypass("s2", "/ws/huge.bin"));
        assert!(!gate.consume_irreversible_write_bypass("s1", "/ws/other.bin"));
        assert!(gate.consume_irreversible_write_bypass("s1", "/ws/huge.bin"));
        assert!(!gate.consume_irreversible_write_bypass("s1", "/ws/huge.bin"));

        gate.grant_irreversible_write_bypass("s1", "/ws/a.bin".into());
        gate.clear_on_turn_boundary(
            "s1",
            TurnBoundaryPolicy {
                clear_denials: false,
                preserve_pending_approvals: true,
            },
        );
        assert!(!gate.consume_irreversible_write_bypass("s1", "/ws/a.bin"));

        gate.grant_irreversible_write_bypass("s1", "/ws/b.bin".into());
        gate.prepare_for_turn_start(
            "s1",
            TurnStartPolicy {
                preserve_turn_denial: true,
                preserve_tool_approval: true,
                clear_pending_approvals: false,
            },
        );
        assert!(!gate.consume_irreversible_write_bypass("s1", "/ws/b.bin"));

        gate.grant_irreversible_write_bypass("s1", "/ws/c.bin".into());
        gate.clear_session("s1");
        assert!(!gate.consume_irreversible_write_bypass("s1", "/ws/c.bin"));
    }
}
