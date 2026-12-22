//! Home/Project write verification wiring, disambiguation card parking, and L3 semantic verify context.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use flowy_agent_core::{
    AcceptanceQueue, BranchHeartbeat, Engine, EngineConfig, PendingCard,
    PromptSubmission, ReceiptState, SessionOrigin, SessionRecord, SessionRole,
    types::{MessageSource, Role},
};

use crate::handle::observer::{self, persist_index};
use crate::handle::{
    AcceptedClaim, AgentRuntime, AgentUpdate, ChatLine, HostState,
    TITLE_MAX_CHARS, TurnStatus, compose_semantic_brief, lock,
    log_storage_io_error, model_route, now_ms, title, workspace_has_user_files,
};

fn append_task_goal(slot: &mut Option<String>, session: &SessionRecord) {
    let Some(name) = session
        .work_contract
        .as_ref()
        .and_then(|contract| contract.goal_capability.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return;
    };
    append_dynamic_tail(
        slot,
        &format!(
            "[TaskGoal]\nThis task is complete when `{name}` returns success. A later tool error does not erase that success. Do not create a file unless expected_files names it."
        ),
    );
}

pub(super) fn append_dynamic_tail(slot: &mut Option<String>, block: &str) {
    let trimmed = block.trim();
    if trimmed.is_empty() {
        return;
    }
    match slot {
        Some(existing) if !existing.trim().is_empty() => {
            existing.push_str("\n\n");
            existing.push_str(trimmed);
        }
        _ => *slot = Some(trimmed.to_owned()),
    }
}

pub(super) struct WriteVerifyConfigInput<'a> {
    pub(super) engine: &'a Arc<Engine>,
    pub(super) config: &'a crate::LlmConfig,
    pub(super) id: &'a str,
    pub(super) core_session: &'a SessionRecord,
    pub(super) cwd: &'a Path,
    pub(super) text: &'a str,
    pub(super) user_display_text: &'a str,
    pub(super) submission: Option<u128>,
    pub(super) reply_to_object_id: Option<&'a str>,
    pub(super) turn_id: &'a str,
    pub(super) prompt_source: &'a MessageSource,
    pub(super) skip_push_user_line: bool,
    pub(super) skip_contract_evolve: bool,
    pub(super) turn_dispatch_receipt_id: &'a Option<String>,
    pub(super) turn_attribution: &'a flowy_agent_core::SubmissionAttribution,
    pub(super) effective_submission: &'a Option<PromptSubmission>,
    pub(super) pre_resolved_contract: Option<crate::verify::BriefContract>,
    pub(super) claim_expected_deliverables:
        &'a [flowy_agent_core::RequiredDeliverable],
    pub(super) effective_dep_ctx:
        &'a Option<crate::handle::work::DependencyContext>,
    pub(super) bound_verify_store: Option<crate::verify::BoundVerifyStore>,
    pub(super) run_config: &'a mut EngineConfig,
    pub(super) dependency_staging_output: &'a mut Option<PathBuf>,
    pub(super) staged_intents_for_turn:
        &'a mut Option<crate::publish_tool::StagedIntentLog>,
    pub(super) pending_claim: &'a mut Option<AcceptedClaim>,
    pub(super) prepared_attachments:
        &'a mut Option<crate::session_attachments::PreparedAttachmentPromotion>,
    pub(super) work_slot_lease:
        &'a mut Option<crate::handle::work::WorkSlotLease>,
    pub(super) direct_business_write:
        &'a mut Option<flowy_agent_store::ScopedBusinessWrite>,
}

pub(super) enum WriteVerifyConfigOutcome {
    Ready { home_delivery: bool },
    ParkedDisambiguation(String),
}

impl AgentRuntime {
    /// Wires `verify_deck`/`verify_artifact`/`publish_file` and resolves Home-mode
    /// delivery contracts.
    pub(super) fn configure_write_verify_and_delivery(
        &self,
        input: WriteVerifyConfigInput<'_>,
    ) -> Result<WriteVerifyConfigOutcome, &'static str> {
        let WriteVerifyConfigInput {
            engine,
            config,
            id,
            core_session,
            cwd,
            text,
            user_display_text,
            submission,
            reply_to_object_id,
            turn_id,
            prompt_source,
            skip_push_user_line,
            skip_contract_evolve,
            turn_dispatch_receipt_id,
            turn_attribution,
            effective_submission,
            pre_resolved_contract,
            claim_expected_deliverables,
            effective_dep_ctx,
            bound_verify_store,
            run_config,
            dependency_staging_output,
            staged_intents_for_turn,
            pending_claim,
            prepared_attachments,
            work_slot_lease,
            direct_business_write,
        } = input;
        let state = &self.state;
        let office_write = crate::office::OfficeAccess::resolve(core_session)
            == crate::office::OfficeAccess::ReadWrite;
        if office_write
            && core_session.origin == SessionOrigin::Home
            && let Some(submission) = submission
            && let Some(session_workspace) = core_session.workspace.as_ref()
            && let Some(store) = state.artifact_store.get().cloned()
        {
            let had_pre_resolved_contract = pre_resolved_contract.is_some();
            let mut contract = if let Some(resolved) = pre_resolved_contract {
                resolved
            } else if skip_contract_evolve {
                core_session.work_contract.as_ref().map_or_default(
                    crate::verify::BriefContract::from_work_contract,
                )
            } else {
                match crate::verify::resolve_contract_sync(
                    core_session.work_contract.as_ref(),
                    text,
                    reply_to_object_id,
                    now_ms(),
                ) {
                    crate::verify::ResolveOutcome::Ambiguous {
                        mut card,
                        ..
                    } => {
                        if let PendingCard::Disambiguation {
                            card_id,
                            dispatch_receipt_id,
                            submission: card_submission,
                            ..
                        } = &mut card
                        {
                            *card_id = format!(
                                "disambig-submission-{submission:032x}"
                            );
                            dispatch_receipt_id
                                .clone_from(turn_dispatch_receipt_id);
                            *card_submission =
                                effective_submission.clone().map(Box::new);
                        }
                        let card_origin = turn_attribution
                            .origin_message_id
                            .clone()
                            .or_else(|| {
                                (!skip_push_user_line).then(|| {
                                    format!("submission-{submission:032x}")
                                })
                            });
                        let parked = self.park_disambiguation_locked(
                            engine,
                            id,
                            card,
                            user_display_text,
                            skip_push_user_line,
                            card_origin,
                            pending_claim.take(),
                        )?;
                        if let Some(promo) = prepared_attachments.take() {
                            promo.commit();
                        }
                        if let Some(mut lease) = work_slot_lease.take() {
                            lease.settle(
                                flowy_agent_store::WorkQueueStatus::Completed,
                            );
                        }
                        drop(direct_business_write.take());
                        return Ok(
                            WriteVerifyConfigOutcome::ParkedDisambiguation(
                                parked,
                            ),
                        );
                    }
                    crate::verify::ResolveOutcome::Resolved {
                        contract,
                        ..
                    } => contract,
                }
            };
            if !had_pre_resolved_contract
                && !skip_contract_evolve
                && self.is_creation_desk_context(core_session, None)
            {
                contract
                    .retain_declared_files(core_session.work_contract.as_ref());
            }
            if crate::handle::gate_trace::enabled() {
                let previous = core_session.work_contract.as_ref();
                for (source, items) in [
                    (
                        "previous",
                        previous
                            .map_or(&[][..], |wc| wc.required_items.as_slice()),
                    ),
                    (
                        "resolved_before_claim",
                        contract.required_items.as_slice(),
                    ),
                    ("claim", claim_expected_deliverables),
                ] {
                    for item in items {
                        tracing::debug!(
                            target: "flowy.delivery_gate", stage = "contract",
                            work_ref = crate::handle::gate_trace::opaque(id),
                            previous_revision = previous.map(|wc| wc.revision),
                            source, skip_contract_evolve, had_pre_resolved_contract,
                            object_ref = item.filename.as_deref().map(std::path::Path::new).map(crate::handle::gate_trace::path_ref),
                            "contract input"
                        );
                    }
                }
            }
            if !skip_contract_evolve && !claim_expected_deliverables.is_empty()
            {
                if core_session.revision_ledger.last().is_some_and(|entry| {
                    entry.write_paths.is_some()
                        && Some(entry.target_version)
                            == pending_claim
                                .as_ref()
                                .and_then(|claim| claim.expected_task_version)
                }) || (core_session.work_contract.is_none()
                    && !had_pre_resolved_contract)
                {
                    contract.replace_required(claim_expected_deliverables);
                } else {
                    contract.merge_required(claim_expected_deliverables);
                }
            }
            let submission_id = format!("submission-{submission:032x}");
            let output_root =
                session_workspace.root.join("outputs").join(&submission_id);
            // Per-submission `outputs/<submission_id>` in Home mode is always
            // isolated turn staging, never shared user-workspace state.
            *dependency_staging_output = Some(output_root.clone());
            flowy_core::fs::create_dir_all(&output_root).map_err(|error| {
                log_storage_io_error(
                    "create turn output directory",
                    &output_root,
                    &error,
                );
                "notice.session_storage_failed"
            })?;
            let delivery = crate::delivery::DeliveryStore::new(
                state.root.join("delivery"),
            );
            let pinned_task_version = pending_claim
                .as_ref()
                .and_then(|claim| claim.expected_task_version);
            if core_session.work_contract.is_some() || !contract.is_empty() {
                let mut wc = contract.to_work_contract();
                wc.goal_capability = core_session
                    .work_contract
                    .as_ref()
                    .and_then(|existing| existing.goal_capability.clone());
                if let Some(pinned) = pinned_task_version {
                    wc.revision = pinned.max(1);
                } else if !skip_contract_evolve && !had_pre_resolved_contract {
                    wc.revision = wc.revision.max(
                        core_session.current_task_version().saturating_add(1),
                    );
                }
                run_config.work_contract = Some(wc);
            }
            let expected_revision = run_config
                .work_contract
                .as_ref()
                .map(|wc| wc.revision.max(1))
                .or_else(|| pinned_task_version.map(|v| v.max(1)));
            let semantic = build_semantic_verify_context(SemanticVerifyInput {
                state,
                engine,
                config,
                session_id: id,
                turn_id,
                messages: &core_session.messages,
                prompt_source,
                text: if skip_contract_evolve { "" } else { text },
            });
            let gate_task = bound_verify_store
                .as_ref()
                .map(|binding| binding.task_id.clone());
            let staged_log: crate::publish_tool::StagedIntentLog =
                Arc::new(Mutex::new(Vec::new()));
            *staged_intents_for_turn = Some(Arc::clone(&staged_log));
            run_config.registry.add_guard(
                crate::handle::guards::staged_office_guard(Arc::clone(
                    &staged_log,
                )),
            );
            crate::office::registry::delivery(
                &run_config.registry,
                delivery.clone(),
                bound_verify_store,
                semantic,
                Some(contract),
                Some(crate::publish_tool::definition_with_revision(
                    store.clone(),
                    Some(delivery),
                    expected_revision,
                    Some(Arc::clone(&staged_log)),
                )),
            );
            let committer: Arc<dyn flowy_agent_core::DeliveryCommitter> =
                if let Some(dep_ctx) = effective_dep_ctx {
                    Arc::new(
                        crate::handle::work::DependencyValidatingCommitter::new(
                            store,
                            Arc::clone(engine),
                            Arc::clone(state),
                            dep_ctx,
                        ),
                    )
                } else {
                    Arc::new(store)
                };
            run_config.delivery_committer =
                Some(if let Some(task) = gate_task {
                    Arc::new(super::delivery_preflight::CheckedDelivery {
                        inner: committer,
                        engine: Arc::clone(engine),
                        state: Arc::clone(state),
                        cwd: cwd.to_path_buf(),
                        output: output_root.clone(),
                        task,
                        writes: pending_claim
                            .as_ref()
                            .map_or_else(Vec::new, |claim| {
                                claim.expected_write_paths.clone()
                            }),
                        intents: staged_log,
                    })
                } else {
                    committer
                });
            let workspace_empty = core_session.messages.is_empty()
                && !workspace_has_user_files(cwd, &submission_id);
            let mut turn_workspace_block = format!(
                "[TurnOutputWorkspace]\ncurrent turn output directory: {}\nREQUIRED: Always write deliverable files directly inside this exact directory (e.g. `outputs/{submission_id}/<filename>` or the full path above) BEFORE calling `publish_file`, even if the task brief mentions \"workspace root\"; `publish_file` rejects files outside this output directory.",
                output_root.display()
            );
            turn_workspace_block.push_str("\nKeep temporary scripts and intermediate files separate from Office deliverables. Verify every Office output before publishing.");
            if workspace_empty {
                turn_workspace_block.push_str(
                    "\nWorkspace status: empty (only the turn output directory exists). Do not search parent directories or run redundant glob/shell discovery looking for existing project files; build deliverables directly from scratch in the output directory above.",
                );
            }
            append_dynamic_tail(
                &mut run_config.dynamic_context_tail,
                &turn_workspace_block,
            );
            append_task_goal(
                &mut run_config.dynamic_context_tail,
                core_session,
            );
            Ok(WriteVerifyConfigOutcome::Ready {
                home_delivery: true,
            })
        } else {
            if office_write {
                let project_contract = if let Some(resolved) =
                    pre_resolved_contract
                {
                    resolved
                } else if !claim_expected_deliverables.is_empty() {
                    crate::verify::BriefContract::from_brief_with_required(
                        text,
                        claim_expected_deliverables,
                    )
                } else if skip_contract_evolve {
                    core_session.work_contract.as_ref().map_or_default(
                        crate::verify::BriefContract::from_work_contract,
                    )
                } else if self.is_creation_desk_context(core_session, None) {
                    let mut contract =
                        crate::verify::BriefContract::from_brief(text);
                    contract.retain_declared_files(
                        core_session.work_contract.as_ref(),
                    );
                    contract
                } else {
                    crate::verify::BriefContract::from_brief(text)
                };
                let semantic =
                    build_semantic_verify_context(SemanticVerifyInput {
                        state,
                        engine,
                        config,
                        session_id: id,
                        turn_id,
                        messages: &core_session.messages,
                        prompt_source,
                        text: if skip_contract_evolve { "" } else { text },
                    });
                let contract_opt =
                    (!project_contract.is_empty()).then_some(project_contract);
                let delivery = crate::delivery::DeliveryStore::new(
                    state.root.join("delivery"),
                );
                crate::office::registry::delivery(
                    &run_config.registry,
                    delivery,
                    bound_verify_store,
                    semantic,
                    contract_opt,
                    None,
                );
            }
            append_task_goal(
                &mut run_config.dynamic_context_tail,
                core_session,
            );
            Ok(WriteVerifyConfigOutcome::Ready {
                home_delivery: false,
            })
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper forwards resolved card origin alongside session lock and pending queue claim"
    )]
    fn park_disambiguation_locked(
        &self,
        engine: &Engine,
        id: &str,
        card: PendingCard,
        text: &str,
        skip_push_user_line: bool,
        origin_message_id: Option<String>,
        pending_claim: Option<AcceptedClaim>,
    ) -> Result<String, &'static str> {
        let state = &self.state;
        let now = now_ms();
        let (dispatch_receipt_id, card_submission) = match &card {
            PendingCard::Disambiguation {
                dispatch_receipt_id,
                submission,
                ..
            } => (
                dispatch_receipt_id.clone(),
                submission.clone().map(|sub| *sub),
            ),
            PendingCard::ToolApproval { .. }
            | PendingCard::ScopeConfirm { .. } => (None, None),
        };
        let card_user_msg_id = origin_message_id.clone();
        engine
            .park_pending_card_with_origin(id, card, None, origin_message_id)
            .map_err(|error| {
                log_storage_io_error(
                    "park disambiguation card",
                    &flowy_agent_core::SessionIndex::path(&state.root),
                    &error,
                );
                state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        let fallback_title = {
            let mut live = lock(&state.live);
            let Some(session) = live.get_mut(id) else {
                drop(live);
                if let Some(claim) = pending_claim {
                    claim.heartbeat_cancel.cancel();
                }
                return Err("notice.agent_failed");
            };
            session.status = TurnStatus::WaitingForUser;
            session.turn_started_at = None;
            session.updated_at = now;
            session.active_dispatch_receipt_id = dispatch_receipt_id;
            session.heartbeat = Some(BranchHeartbeat {
                last_completed: session
                    .heartbeat
                    .as_ref()
                    .and_then(|hb| hb.last_completed.clone()),
                last_completed_at_ms: session
                    .heartbeat
                    .as_ref()
                    .and_then(|hb| hb.last_completed_at_ms),
                current_action: "waiting_for_user".to_owned(),
                next_check_hint: Some(
                    "awaiting disambiguation card selection".to_owned(),
                ),
                awaiting_evidence: true,
            });
            if !skip_push_user_line {
                session.projection.push_user_with_submission(
                    text,
                    card_user_msg_id,
                    card_submission,
                );
            }
            session.projection.lines.push(ChatLine::Status {
                text: TurnStatus::WaitingForUser.key().into(),
            });
            let title = if session.titled
                || session.role == SessionRole::Worker
                || observer::is_internal_control_line_text(text)
            {
                None
            } else {
                session.title = title::clamp_title(
                    &title::fallback_title(text, TITLE_MAX_CHARS),
                    TITLE_MAX_CHARS,
                );
                session.titled = true;
                session.auto_title_pending = true;
                Some(session.title.clone())
            };
            drop(live);
            title
        };
        if let Some(title) = fallback_title
            && engine.set_session_title(id, title, true).is_err()
        {
            state.report_storage_error();
        }
        if let Some(claim) = pending_claim {
            claim.heartbeat_cancel.cancel();
            let queue = AcceptanceQueue::new(state.root.clone());
            if queue
                .complete(&claim.receipt_id, &claim.attempt_id, now)
                .unwrap_or(false)
            {
                state.push_update(AgentUpdate::Receipt {
                    id: claim.receipt_id,
                    state: ReceiptState::Completed,
                });
            }
        }
        if persist_index(state).is_err() {
            state.report_storage_error();
        }
        state.push_update(AgentUpdate::Session { id: id.to_owned() });
        state.push_update(AgentUpdate::Sessions);
        Ok(id.to_owned())
    }
}

struct SemanticVerifyInput<'a> {
    state: &'a Arc<HostState>,
    engine: &'a Arc<Engine>,
    config: &'a crate::LlmConfig,
    session_id: &'a str,
    turn_id: &'a str,
    messages: &'a [flowy_agent_core::Message],
    prompt_source: &'a MessageSource,
    text: &'a str,
}

fn build_semantic_verify_context(
    input: SemanticVerifyInput<'_>,
) -> Option<crate::semantic_verify::SemanticContext> {
    if !input.state.semantic_verify_enabled.load(Ordering::Acquire) {
        return None;
    }
    let api_key = input.config.api_key.as_ref()?;
    let prior_user_turns = input
        .messages
        .iter()
        .filter(|msg| {
            msg.role == Role::User && matches!(msg.source, MessageSource::User)
        })
        .count();
    let turn_index = if matches!(input.prompt_source, MessageSource::User) {
        prior_user_turns
    } else {
        prior_user_turns.saturating_sub(1)
    };
    let brief = compose_semantic_brief(input.messages, input.text);
    let mut route = model_route(input.config);
    route.turn_id = Some(input.turn_id.to_owned());
    route.session_id = Some(input.session_id.to_owned());
    let telemetry_engine = Arc::clone(input.engine);
    let telemetry_state = Arc::clone(input.state);
    let telemetry_session_id = input.session_id.to_owned();
    let telemetry_sink: crate::semantic_verify::SemanticTelemetrySink =
        Arc::new(move |records| {
            if !records.is_empty()
                && telemetry_engine
                    .append_session_telemetry(&telemetry_session_id, records)
                    .is_ok()
            {
                telemetry_state
                    .telemetry_revision
                    .fetch_add(1, Ordering::Release);
            }
        });
    Some(crate::semantic_verify::SemanticContext {
        brief,
        route,
        api_key: api_key.clone(),
        turn_index,
        telemetry_sink: Some(telemetry_sink),
    })
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use flowy_agent_core::PendingCard;

    use crate::handle::{AgentHandle, lock};

    #[test]
    fn park_disambiguation_missing_live_session_returns_error_without_panicking()
     {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-park-missing-live-{}-{stamp}",
            std::process::id()
        ));
        flowy_core::fs::create_dir_all(&root).expect("create test root");

        let handle = AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..crate::LlmConfig::default()
            },
        );
        let sid = handle.create_session().expect("create session");
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");
        lock(&handle.inner.state.live).remove(&sid);

        let result = handle.inner.park_disambiguation_locked(
            &engine,
            &sid,
            PendingCard::Disambiguation {
                card_id: "card-missing-live".to_owned(),
                created_at_ms: 1,
                prompt: "choose".to_owned(),
                impact_boundary: "files".to_owned(),
                options: Vec::new(),
                allow_multi: false,
                dispatch_receipt_id: None,
                submission: None,
            },
            "choose",
            false,
            None,
            None,
        );

        assert_eq!(result, Err("notice.agent_failed"));
        drop(handle);
        let _ = flowy_core::fs::remove_dir_all(&root);
    }
}
