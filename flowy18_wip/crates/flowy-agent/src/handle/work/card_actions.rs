//! Structured card action dispatch, dead-receipt retry safety, and provider approval binding checks.

use flowy_agent_core::{SessionRole, ToolProviderContext, ToolRegistry};

use crate::handle::guards::{
    PreStagedWorkerProviders, merge_staged_providers, normalize_cwd_key,
    stage_tool_providers,
};
use crate::handle::{
    AcceptanceQueue, AgentHandle, AgentUpdate, CardAction, CardActionOutcome,
    Ordering, ProviderApprovalBinding, ReceiptState, SessionRecord, TurnStatus,
    lock, now_ms,
};

impl AgentHandle {
    /// Apply a structured card-level action inside the host kernel without
    /// coupling presentation widgets to storage or queue internals.
    pub fn apply_card_action(
        &self,
        action: CardAction,
    ) -> Result<CardActionOutcome, &'static str> {
        match action {
            CardAction::OverrideDeliver {
                session_id,
                report_id,
                artifact_path,
            } => {
                let artifact_id = self.override_deliver_artifact(
                    &session_id,
                    &report_id,
                    &artifact_path,
                )?;
                Ok(CardActionOutcome::ArtifactDelivered { artifact_id })
            }
            CardAction::RetryDelivery {
                session_id,
                submission_id,
            } => {
                self.retry_delivery_for_submission(
                    &session_id,
                    submission_id.as_deref(),
                )?;
                Ok(CardActionOutcome::DeliveryRetried)
            }
            CardAction::RetryDeadReceipt { receipt_id } => {
                let queue = AcceptanceQueue::new(self.inner.state.root.clone());
                let receipt = queue
                    .get(&receipt_id)
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .filter(|r| {
                        r.dead && !r.cancelled && r.completed_at_ms.is_none()
                    })
                    .ok_or("notice.receipt_gave_up")?;
                let target_sid = receipt
                    .target_session_id
                    .as_deref()
                    .or(receipt.session_hint.as_deref())
                    .map(str::to_owned);
                let engine = lock(&self.inner.engine).clone();
                let (engine_err, delivery_target) = target_sid
                    .as_deref()
                    .and_then(|sid| {
                        engine.as_ref().and_then(|eng| eng.session(sid))
                    })
                    .map_or((None, None), |rec| {
                        let err = match &rec.status {
                            flowy_agent_core::TurnState::Error { message } => {
                                Some(message.clone())
                            }
                            _ => None,
                        };
                        let has_commit = receipt
                            .submission_id
                            .as_deref()
                            .is_some_and(|sub| {
                                rec.delivery_commits
                                    .iter()
                                    .any(|c| c.submission_id == sub)
                            });
                        let deliv = has_commit.then(|| {
                            (rec.id.clone(), receipt.submission_id.clone())
                        });
                        (err, deliv)
                    });
                let effective_error = receipt
                    .last_error
                    .as_deref()
                    .map(str::to_owned)
                    .or(engine_err);
                let verifier =
                    lock(&self.inner.state.external_effect_verifier).clone();
                let decision = flowy_agent_core::evaluate_retry_safety(
                    effective_error.as_deref(),
                    delivery_target,
                    &receipt.pending_effects,
                    verifier.as_ref(),
                );
                match decision {
                    flowy_agent_core::RetrySafetyDecision::UseDeliveryRetry {
                        session_id,
                        submission_id,
                    } => {
                        {
                            let mut live = lock(&self.inner.state.live);
                            if let Some(sess) = live.get_mut(&session_id)
                                && !sess.status.is_busy()
                            {
                                sess.status = TurnStatus::DeliveryFailed;
                            }
                        }
                        self.retry_delivery_for_submission(
                            &session_id,
                            submission_id.as_deref(),
                        )?;
                        let _ = queue.resolve_dead_verified_complete(
                            &receipt_id,
                            now_ms(),
                        );
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: receipt_id,
                            state: ReceiptState::Completed,
                        });
                        self.inner.kick_autonomous_drain();
                        Ok(CardActionOutcome::DeliveryRetried)
                    }
                    flowy_agent_core::RetrySafetyDecision::AlreadyAppliedSettled {
                        ..
                    } => {
                        let _ = queue.resolve_dead_verified_complete(
                            &receipt_id,
                            now_ms(),
                        );
                        if let Some(sid) = target_sid.as_deref() {
                            if let Some(eng) = &engine {
                                let _ = eng.clear_pending_cards(
                                    sid,
                                    flowy_agent_core::TurnState::Idle,
                                );
                                if let Some(sub) =
                                    receipt.submission_id.as_deref()
                                {
                                    let _ = eng.set_submission_outcome(
                                        sid,
                                        sub,
                                        flowy_agent_core::SubmissionOutcome::Completed,
                                    );
                                }
                            }
                            if let Some(sess) =
                                lock(&self.inner.state.live).get_mut(sid)
                            {
                                sess.status = TurnStatus::Completed;
                                sess.turn_started_at = None;
                                sess.updated_at = now_ms();
                            }
                            self.inner.state.push_update(
                                AgentUpdate::Session {
                                    id: sid.to_owned(),
                                },
                            );
                        }
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: receipt_id,
                            state: ReceiptState::Completed,
                        });
                        self.inner.kick_autonomous_drain();
                        Ok(CardActionOutcome::DeliveryRetried)
                    }
                    flowy_agent_core::RetrySafetyDecision::NeedsVerification {
                        reason,
                        ..
                    } => {
                        let _ = queue.mark_needs_verification(
                            &receipt_id,
                            &reason,
                            now_ms(),
                        );
                        Err("notice.retry_needs_verification")
                    }
                    flowy_agent_core::RetrySafetyDecision::DeterministicBlocked {
                        ..
                    } => Err("notice.retry_deterministic_blocked"),
                    flowy_agent_core::RetrySafetyDecision::SafeRetry => {
                        if !self.inner.can_execute_target(target_sid.as_deref()) {
                            return Err("notice.history_outside_chat");
                        }
                        if let Some(sid) = target_sid.as_deref() {
                            self.inner.ensure_session_route_allowed(sid)?;
                        } else if !self.inner.can_send_new_session_route() {
                            return Err("notice.route_identity_unverified");
                        }
                        let Some(requeued) =
                            queue.retry_dead(&receipt_id, now_ms()).map_err(
                                |_| {
                                    self.inner.state.report_storage_error();
                                    "notice.session_storage_failed"
                                },
                            )?
                        else {
                            return Err("notice.receipt_gave_up");
                        };
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: receipt_id,
                            state: ReceiptState::Cancelled,
                        });
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: requeued.id.clone(),
                            state: ReceiptState::Queued,
                        });
                        if self
                            .inner
                            .state
                            .autonomous_drain
                            .load(Ordering::Acquire)
                        {
                            self.inner.kick_autonomous_drain();
                        }
                        Ok(CardActionOutcome::ReceiptRequeued {
                            receipt_id: requeued.id,
                        })
                    }
                }
            }
            CardAction::ResolveCard {
                session_id,
                card_id,
                selection,
            } => self.resolve_card_action(&session_id, &card_id, selection),
            CardAction::DismissAttention {
                session_id,
                event_key,
            } => {
                let changed =
                    self.dismiss_attention(&session_id, &event_key)?;
                Ok(CardActionOutcome::AttentionDismissed { event_key, changed })
            }
        }
    }

    pub(super) fn verify_provider_approval_binding(
        &self,
        session_id: &str,
        record: &SessionRecord,
        tool_name: &str,
        args_hash: &str,
        pre_staged: &mut Option<PreStagedWorkerProviders>,
    ) -> Result<ProviderApprovalBinding, &'static str> {
        if record.role == SessionRole::Router
            || record.access_mode == flowy_agent_core::WorkAccessMode::ReadOnly
        {
            return Err("session no longer permits write providers");
        }
        let binding = self
            .inner
            .state
            .approvals
            .pending_provider_approval(session_id, args_hash)
            .ok_or("provider approval missing or runtime restarted")?;
        if binding.tool_name != tool_name {
            return Err("approved tool name changed");
        }
        let skills = self.inner.admitted_skills(pre_staged.as_ref())?;
        let providers = self.inner.turn_providers(&skills);
        if !providers.iter().any(|entry| {
            entry.registration_id == binding.registration_id
                && entry.provider.id().trim() == binding.provider_id
        }) {
            return Err("provider instance was replaced or unregistered");
        }
        let current_cwd = self.inner.resolve_session_cwd(session_id, record);
        let current_cwd_key = normalize_cwd_key(&current_cwd);
        let active_skill_ids = binding.active_skill_ids.clone();
        if binding.cwd_key != current_cwd_key {
            return Err("session working directory changed");
        }
        let staged = if let Some(existing) = pre_staged.as_ref().filter(|pre| {
            pre.matches(
                session_id,
                &current_cwd_key,
                &record.origin,
                record.access_mode,
                &active_skill_ids,
                &providers,
            )
        }) {
            existing.staged.clone()
        } else {
            let ctx = ToolProviderContext {
                session_id,
                cwd: &current_cwd,
                origin: &record.origin,
                access_mode: record.access_mode,
                active_skill_ids: &active_skill_ids,
            };
            let fresh = stage_tool_providers(&providers, &ctx);
            *pre_staged = Some(PreStagedWorkerProviders {
                skills,
                session_id: session_id.to_owned(),
                cwd_key: current_cwd_key,
                origin: record.origin.clone(),
                access_mode: record.access_mode,
                active_skill_ids,
                provider_signatures: providers
                    .iter()
                    .map(|p| {
                        (p.provider.id().trim().to_owned(), p.registration_id)
                    })
                    .collect(),
                staged: fresh.clone(),
            });
            fresh
        };
        let mounted = merge_staged_providers(&ToolRegistry::new(), &staged);
        let Some(prov) = mounted.provenance.get(tool_name) else {
            return Err("tool is no longer mounted");
        };
        if prov.provider_id != binding.provider_id
            || prov.registration_id != binding.registration_id
            || prov.tool_fingerprint != binding.tool_fingerprint
        {
            return Err("tool definition, version, or provider changed");
        }
        Ok(binding)
    }
}
