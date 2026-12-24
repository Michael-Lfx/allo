//! Conversation artifact backfill, turn capture, delivery audit, and Office bypass verification.

use crate::handle::{
    AgentUpdate, ArtifactStore, DeliveryCommit, Engine, HostState, Path,
    SessionRecord, SubmissionOutcome, lock, log_storage_io_error, now_ms,
};

/// Never re-import a previous turn's path against the current contract. It
/// may now contain the user's later edits, even if the filename was reused.
fn revision_allows_capture(
    session: &SessionRecord,
    write: &crate::conversation_artifacts::ConversationWrite,
) -> bool {
    let Some(correction) = session.revision_ledger.last() else {
        return true;
    };
    let revision = session.current_task_version();
    if session.submission_revisions.get(&write.turn_id) != Some(&revision) {
        return false;
    }
    if correction.target_version != revision {
        return true;
    }
    let Some(workspace) = session.workspace.as_ref() else {
        return false;
    };
    let submission = write
        .turn_id
        .strip_prefix("submission-")
        .and_then(|id| u128::from_str_radix(id, 16).ok());
    crate::handle::work::revision_targets::WriteScope::for_turn(
        session,
        &workspace.root,
        submission,
    )
    .is_none_or(|scope| {
        scope
            .check("publish_file", &serde_json::json!({"path": write.raw_path}))
            .is_none()
    })
}

pub(in crate::handle) fn backfill_conversation_artifacts(
    state: &HostState,
    engine: &Engine,
) {
    let Some(store) = state.artifact_store.get().cloned() else {
        return;
    };
    for session in engine.sessions() {
        if !crate::conversation_artifacts::session_supports_import(&session) {
            continue;
        }
        match store.source_deleted(&session.id) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => {
                log_storage_io_error(
                    "read source deletion marker before artifact backfill",
                    &state.root.join("artifacts"),
                    &error,
                );
                state.report_storage_error();
                continue;
            }
        }
        let writes: Vec<_> =
            crate::conversation_artifacts::parse_successful_writes(
                &session.messages,
            )
            .into_iter()
            .filter(|write| revision_allows_capture(&session, write))
            .filter(|write| {
                !matches!(
                    session.submission_outcomes.get(&write.turn_id),
                    Some(
                        SubmissionOutcome::Failed { .. }
                            | SubmissionOutcome::Aborted
                    )
                )
            })
            .collect();
        if writes.is_empty() {
            continue;
        }
        let contract_revision = session
            .work_contract
            .as_ref()
            .map(|contract| contract.revision.max(1));
        let gate =
            crate::delivery::DeliveryStore::new(state.root.join("delivery"));
        let commits =
            crate::conversation_artifacts::prepare_conversation_artifacts_gated(
                &store,
                Some(&gate),
                &session,
                &writes,
            );
        persist_conversation_commits(
            engine,
            &store,
            state,
            commits,
            contract_revision,
        );
    }
}

pub(in crate::handle) fn capture_turn_artifacts(
    engine: &Engine,
    state: &HostState,
    session_id: &str,
    submission: Option<u128>,
    pool_task_id: &str,
    expected_write_paths: &[String],
) {
    let Some(submission) = submission else {
        return;
    };
    let Some(session) = engine.session(session_id) else {
        return;
    };
    let turn_id =
        crate::conversation_artifacts::turn_id_for_submission(submission);
    if !session.messages.iter().any(|message| message.id == turn_id) {
        tracing::warn!(
            target: "flowy.storage",
            session = %session_id,
            turn = %turn_id,
            "conversation artifact import could not locate the finished turn"
        );
        return;
    }
    let mut writes =
        crate::conversation_artifacts::parse_successful_writes_for_turn(
            &session.messages,
            &turn_id,
        );
    let gate = crate::delivery::DeliveryStore::new(state.root.join("delivery"));
    if let Some(workspace) = session.workspace.as_ref() {
        match state.work_pool.existing_runtime_store() {
            Ok(Some(rt_store)) => {
                reconcile_turn_bound_verify_reports(
                    &rt_store,
                    &gate,
                    state,
                    &mut TurnVerifyReconcileInput {
                        session: &session,
                        workspace_root: &workspace.root,
                        pool_task_id,
                        writes: &mut writes,
                        turn_id: &turn_id,
                        expected_write_paths,
                    },
                );
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    error = %err,
                    "refusing artifact capture while runtime store is unreadable"
                );
                state.report_storage_error();
                return;
            }
        }
    }
    writes.retain(|write| revision_allows_capture(&session, write));
    if writes.is_empty() {
        return;
    }
    let Some(store) = state.artifact_store.get().cloned() else {
        state.report_storage_error();
        return;
    };
    let turn_revision = session.submission_revisions.get(&turn_id).copied();
    let commits =
        crate::conversation_artifacts::prepare_conversation_artifacts_gated(
            &store,
            Some(&gate),
            &session,
            &writes,
        );
    if persist_conversation_commits(
        engine,
        &store,
        state,
        commits,
        turn_revision,
    ) {
        crate::handle::work::reconcile_partial_work_for_revision(
            engine,
            &store,
            session_id,
            turn_revision,
        );
        state.push_update(AgentUpdate::Artifacts);
    }
}

fn persist_conversation_commits(
    engine: &Engine,
    store: &ArtifactStore,
    state: &HostState,
    commits: Vec<DeliveryCommit>,
    contract_revision: Option<u32>,
) -> bool {
    let mut imported = false;
    for commit in commits {
        if let Err(error) = engine.record_delivery_commit(&commit) {
            log_storage_io_error(
                "persist conversation artifact commit",
                &flowy_agent_core::SessionIndex::path(&state.root),
                &error,
            );
            store.record_import_diagnostic(format!(
                "Could not persist artifact commit for {}: {error}",
                commit.session_id
            ));
            state.report_storage_error();
            continue;
        }
        if let Some(revision) = contract_revision {
            let _ = engine.record_submission_revision(
                &commit.session_id,
                &commit.submission_id,
                revision,
            );
        }
        if let Err(error) = store.commit_prepared(&commit) {
            log_storage_io_error(
                "commit conversation artifact",
                &state.root.join("artifacts"),
                &error,
            );
            store.record_import_diagnostic(format!(
                "Could not commit conversation artifact for {}: {error}",
                commit.session_id
            ));
            state.report_storage_error();
            continue;
        }
        confirm_commit_audit(&state.root, store, &commit);
        imported = true;
    }
    imported
}

struct TurnVerifyReconcileInput<'a> {
    session: &'a SessionRecord,
    workspace_root: &'a Path,
    pool_task_id: &'a str,
    writes: &'a mut Vec<crate::conversation_artifacts::ConversationWrite>,
    turn_id: &'a str,
    expected_write_paths: &'a [String],
}

/// Ensures any Office artifact written during this turn has its bound
/// `VerifyReportRecord` freshness synced (catching post-verify writes) and
/// persists a four-state bound report into `RuntimeStore` + `.flowy/reports/`
/// if a legacy `DeliveryStore` report exists without a runtime-store row yet.
fn reconcile_turn_bound_verify_reports(
    rt_store: &flowy_agent_store::RuntimeStore,
    gate: &crate::delivery::DeliveryStore,
    state: &HostState,
    input: &mut TurnVerifyReconcileInput<'_>,
) {
    let session_id = input.session.id.as_str();
    let workspace_root = input.workspace_root;
    let pool_task_id = input.pool_task_id;
    let hinted = lock(&state.latest_verify_refs)
        .get(session_id)
        .filter(|h| h.task_id.as_str() == pool_task_id)
        .cloned();
    if let Some(hint) = hinted
        && let Ok(Some(record)) = rt_store.get_verify_report(&hint.run_id)
    {
        let _ = crate::handle::work::evaluate_live_freshness(
            rt_store,
            Some(&hint.workspace_root),
            &record,
            &hint.artifact_path,
        );
        if let Ok(task_id) = flowy_agent_store::TaskId::new(pool_task_id) {
            audit_expected_office_deliverables_for_bypass(
                rt_store, gate, state, input, &task_id,
            );
        }
        return;
    }
    let Ok(task_id) = flowy_agent_store::TaskId::new(pool_task_id) else {
        return;
    };
    if let Ok(Some(existing)) = rt_store.latest_verify_report_for_task(&task_id)
    {
        if let Some(path) = crate::handle::work::resolve_report_artifact_path(
            rt_store,
            &existing,
            Some(workspace_root),
            None,
        ) {
            let _ = crate::handle::work::evaluate_live_freshness(
                rt_store,
                Some(workspace_root),
                &existing,
                &path,
            );
        }
        audit_expected_office_deliverables_for_bypass(
            rt_store, gate, state, input, &task_id,
        );
        return;
    }
    for write in input.writes.iter().rev() {
        let candidate = {
            let p = Path::new(&write.raw_path);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                workspace_root.join(p)
            }
        };
        if !crate::handle::work::is_deterministic_office_extension(&candidate) {
            continue;
        }
        let Ok(Some(legacy)) = gate.latest_report(&candidate) else {
            continue;
        };
        let Ok(run_id) = flowy_agent_store::RunId::new(&legacy.id) else {
            continue;
        };
        let outcomes = if legacy.issues.is_empty() {
            vec![flowy_agent_store::NamedCheckOutcome {
                check_name: "delivery_verify".to_owned(),
                outcome: flowy_agent_store::CheckOutcome::Pass,
            }]
        } else {
            legacy
                .issues
                .iter()
                .map(|issue| flowy_agent_store::NamedCheckOutcome {
                    check_name: format!("{}:{}", issue.code, issue.field),
                    outcome: flowy_agent_store::CheckOutcome::Fail {
                        code: issue.code.clone(),
                        detail: issue.field.clone(),
                    },
                })
                .collect()
        };
        if let Ok((persisted, _)) =
            crate::verify::report_binding::persist_live_verify_report(
                rt_store,
                workspace_root,
                &candidate,
                &run_id,
                &task_id,
                outcomes,
                crate::handle::work::now_ms_i64(),
            )
        {
            lock(&state.latest_verify_refs).insert(
                session_id.to_owned(),
                crate::handle::work::LatestVerifyRef {
                    run_id: persisted.run_id,
                    task_id: persisted.task_id,
                    workspace_root: workspace_root.to_path_buf(),
                    artifact_path: candidate,
                },
            );
            break;
        }
    }
    audit_expected_office_deliverables_for_bypass(
        rt_store, gate, state, input, &task_id,
    );
}

/// Project delivery receipts must point to an actual call in this submission.
/// Report identifiers belong to the verification store, not the tool transcript.
fn verification_call(
    session: &SessionRecord,
    turn: &str,
    report_id: &str,
) -> Option<String> {
    use flowy_agent_core::{ContentBlock, MessageSource};
    for message in session.messages.iter().rev().take_while(|m| m.id != turn) {
        let MessageSource::Tool { tool } = &message.source else {
            continue;
        };
        if !matches!(tool.as_str(), "verify_deck" | "verify_artifact") {
            continue;
        }
        for block in &message.content {
            if let ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } = block
                && *is_error != Some(true)
                && content.iter().filter_map(ContentBlock::as_text).any(
                    |text| {
                        serde_json::from_str::<serde_json::Value>(text)
                            .is_ok_and(|v| {
                                v["ok"] == true && v["report_id"] == report_id
                            })
                    },
                )
            {
                return Some(tool_call_id.clone());
            }
        }
    }
    None
}

/// Detects expected Office deliverables (`.pptx`/`.docx`/`.xlsx`) that exist
/// on disk inside `workspace_root` (including subdirectory `expected_write_paths`)
/// without a matching controlled `mutation_wal` entry and/or bound
/// `VerifyReportRecord`, logging an audit warning and persisting a fail-closed
/// `CheckOutcome::Fail` report when unverified so shell/script bypasses are
/// never silently treated as verified.
fn audit_expected_office_deliverables_for_bypass(
    rt_store: &flowy_agent_store::RuntimeStore,
    gate: &crate::delivery::DeliveryStore,
    state: &HostState,
    input: &mut TurnVerifyReconcileInput<'_>,
    task_id: &flowy_agent_store::TaskId,
) {
    let session = input.session;
    let workspace_root = input.workspace_root;
    let mut candidate_rel_paths: Vec<&str> = Vec::new();
    if let Some(contract) = session.work_contract.as_ref() {
        for item in &contract.required_items {
            if let Some(fname) = item
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                candidate_rel_paths.push(fname);
            }
        }
    }
    for raw in input.expected_write_paths {
        let trimmed =
            raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if !trimmed.is_empty() {
            candidate_rel_paths.push(trimmed);
        }
    }
    if candidate_rel_paths.is_empty() {
        return;
    }
    let wal_entries = rt_store.list_mutation_wal(task_id).unwrap_or_default();
    let reports = rt_store
        .list_verify_reports_for_task(task_id)
        .unwrap_or_default();
    let expected_rev = session
        .work_contract
        .as_ref()
        .map(|contract| contract.revision.max(1));
    let mut audited_paths: Vec<std::path::PathBuf> = Vec::new();
    for fname in candidate_rel_paths {
        if !crate::handle::guards::confined_to(workspace_root, fname) {
            continue;
        }
        let candidate = workspace_root.join(fname);
        if audited_paths.iter().any(|existing| {
            crate::verify::report_binding::paths_match_normalized(
                existing, &candidate,
            ) || existing == &candidate
        }) {
            continue;
        }
        audited_paths.push(candidate.clone());
        if !crate::handle::work::is_deterministic_office_extension(&candidate) {
            continue;
        }
        let Ok(meta) = flowy_core::fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !meta.file_type().is_file()
            || meta.file_type().is_symlink()
            || crate::handle::guards::is_windows_reparse_point(&meta)
        {
            continue;
        }
        let has_committed_wal = wal_entries.iter().any(|entry| {
            entry.intent_state == flowy_agent_store::WalIntentState::Committed
                && crate::verify::report_binding::paths_match_normalized(
                    Path::new(&entry.target_path),
                    &candidate,
                )
        });
        let bound_report = reports.iter().find(|report| {
            crate::handle::work::resolve_report_artifact_path(
                rt_store,
                report,
                Some(workspace_root),
                None,
            )
            .is_some_and(|rep_path| {
                crate::verify::report_binding::paths_match_normalized(
                    &rep_path, &candidate,
                )
            })
        });
        // Skill outputs have no native writer call to import. Only accept an
        // expected Project path with a fresh passing report from THIS task.
        // The artifact store checks the digest and revision again at import.
        if let Some(report) = bound_report {
            if matches!(session.origin, flowy_agent_core::SessionOrigin::Project { .. })
                && !input.writes.iter().any(|w| workspace_root.join(&w.raw_path) == candidate)
                && let Some(tool_call_id) = verification_call(session, input.turn_id, report.run_id.as_str())
                && matches!(
                    crate::handle::work::evaluate_live_freshness(
                        rt_store, Some(workspace_root), report, &candidate,
                    ),
                    crate::verify::report_binding::FreshnessVerdict::FreshPassed(_)
                )
                && matches!(gate.check_for_revision(&candidate, expected_rev), Ok(None))
            {
                input.writes.push(crate::conversation_artifacts::ConversationWrite {
                    raw_path: fname.to_owned(),
                    tool_call_id,
                    turn_id: input.turn_id.to_owned(),
                });
            }
            continue;
        }
        let has_legacy_pass = matches!(
            gate.check_for_revision(&candidate, expected_rev),
            Ok(None)
        );
        tracing::warn!(
            target: "flowy.verify",
            event = "office_controlled_channel_bypass",
            session_id = %session.id,
            task_id = %task_id.as_str(),
            path = %candidate.display(),
            has_committed_wal,
            "expected Office deliverable exists on disk without controlled WAL and/or bound verify report"
        );
        if !has_legacy_pass {
            let code = if has_committed_wal {
                "OFFICE_UNVERIFIED"
            } else {
                "CONTROLLED_WRITE_BYPASS"
            };
            let run_id_raw =
                format!("audit-bypass-{}", crate::handle::next_stamp());
            if let Ok(run_id) = flowy_agent_store::RunId::new(&run_id_raw)
                && let Ok((persisted, _)) =
                    crate::verify::report_binding::persist_live_verify_report(
                        rt_store,
                        workspace_root,
                        &candidate,
                        &run_id,
                        task_id,
                        vec![flowy_agent_store::NamedCheckOutcome {
                            check_name: "controlled_write_channel".to_owned(),
                            outcome: flowy_agent_store::CheckOutcome::Fail {
                                code: code.to_owned(),
                                detail: format!(
                                    "Office deliverable '{fname}' exists on disk without bound verification report (has_wal={has_committed_wal})"
                                ),
                            },
                        }],
                        crate::handle::work::now_ms_i64(),
                    )
            {
                lock(&state.latest_verify_refs).insert(
                    session.id.clone(),
                    crate::handle::work::LatestVerifyRef {
                        run_id: persisted.run_id,
                        task_id: persisted.task_id,
                        workspace_root: workspace_root.to_path_buf(),
                        artifact_path: candidate,
                    },
                );
            }
        }
    }
}

/// Confirm `deliver` audit events strictly after `commit`'s Library delivery
/// marker exists on disk. Idempotent across startup recovery and retries.
pub(in crate::handle) fn confirm_commit_audit(
    root: &Path,
    store: &ArtifactStore,
    commit: &DeliveryCommit,
) {
    if !commit.completed_successfully {
        return;
    }
    let gate = crate::delivery::DeliveryStore::new(root.join("delivery"));
    let now = now_ms();
    for artifact_id in &commit.artifact_ids {
        if let Ok(Some(record)) = store.get(artifact_id) {
            let _ = gate.confirm_delivered_by_hash(
                &record.manifest.receipt.sha256,
                now,
            );
        }
    }
}

pub(in crate::handle) fn sync_artifact_title(
    state: &HostState,
    engine: &Engine,
    id: &str,
) {
    if let Some(store) = state.artifact_store.get()
        && let Some(record) = engine.session(id)
    {
        let commits: Vec<_> = record
            .delivery_commits
            .into_iter()
            .filter(|commit| {
                (record.dependency.is_none() && commit.dependency.is_none())
                    || store
                        .has_delivery_marker(
                            &commit.session_id,
                            &commit.submission_id,
                        )
                        .unwrap_or(false)
            })
            .collect();
        if let Err(error) = store.recover_commits(&commits) {
            log_storage_io_error(
                "update artifact source title",
                &state.root.join("artifacts"),
                &error,
            );
            state.report_storage_error();
        }
    }
}
