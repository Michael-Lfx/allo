//! Host-only post-turn terminal `done` gate checking Office verification and WAL freshness.

use std::path::{Path, PathBuf};

use flowy_agent_core::{LoopOutcome, RunError, SessionRecord};

use crate::handle::{HostState, lock};

use super::mutated_paths::{
    read_turn_wal, resolve_mutated_tool_path, submission_mutated_files,
    union_terminal_gate_wal_mutations,
};

pub(super) struct TerminalGateInput<'a> {
    pub(super) state: &'a HostState,
    pub(super) record: Option<SessionRecord>,
    pub(super) staged: Option<&'a [(String, String, String)]>,
    pub(super) session_id: &'a str,
    pub(super) pool_task_id: &'a str,
    pub(super) cwd: &'a Path,
    pub(super) dependency_staging_output: Option<&'a Path>,
    pub(super) expected_sub: Option<&'a str>,
    pub(super) expected_write_paths_for_post: &'a [String],
    pub(super) dep_superseded: bool,
    pub(super) outcome: &'a Result<LoopOutcome, RunError>,
    pub(super) live_delivery_failed: bool,
    pub(super) live_verified_passed: Option<bool>,
}

pub(super) struct TerminalGateVerdict {
    pub(super) terminal_blocked: bool,
    pub(super) office_unverified_blocked: bool,
    pub(super) fallback_pool_status: flowy_agent_store::WorkQueueStatus,
}

/// Skill scripts write outside the text tools' WAL. Inspect the isolated
/// turn output tree independently of script-reported paths or tool names.
fn office_outputs(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    use flowy_core::fs;
    use std::io::Error;
    let mut pending = vec![root.to_path_buf()];
    let mut remaining = 2048usize;
    let mut paths = Vec::new();
    while let Some(dir) = pending.pop() {
        flowy_core::persistence::ensure_no_symlink_components(&dir)
            .map_err(Error::other)?;
        for entry in fs::read_dir(&dir)? {
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| Error::other("Too many turn outputs"))?;
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if fs::is_unsafe_link_metadata(&path, &meta) {
                return Err(Error::other("Linked turn output"));
            }
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file()
                && crate::handle::work::is_deterministic_office_extension(&path)
            {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

/// A rejected required file stays on disk for explicit user override. It is
/// not part of the delivered subset. Only apply this to scan-only discoveries,
/// never to writes already identified by the WAL or tool history.
fn rejected_missing_item(
    record: &SessionRecord,
    sub: &str,
    staged: Option<&[(String, String, String)]>,
    output: &Path,
    path: &Path,
    gate: &crate::delivery::DeliveryStore,
) -> bool {
    use crate::verify::report_binding::paths_match_normalized;
    use flowy_agent_core::SubmissionOutcome;

    let Some(contract) = &record.work_contract else {
        return false;
    };
    let Some(name) = contract.required_items.iter().find_map(|item| {
        let name = item.filename.as_deref()?.trim();
        (crate::handle::guards::confined_to(output, name)
            && paths_match_normalized(&output.join(name), path))
        .then_some(name)
    }) else {
        return false;
    };
    let excluded = match staged {
        Some(items) => {
            !items.is_empty()
                && !items.iter().any(|(_, raw, _)| {
                    paths_match_normalized(Path::new(raw), path)
                })
        }
        None => {
            matches!(
                record.submission_outcomes.get(sub),
                Some(SubmissionOutcome::Partial { missing }) if missing.iter().any(|m| m == name)
            ) && record.delivery_commits.iter().any(|c| {
                c.submission_id == sub
                    && c.completed_successfully
                    && !c.artifact_ids.is_empty()
            })
        }
    };
    excluded
        && gate.latest_report(path).is_ok_and(|report| {
            report.is_some_and(|r| {
                !r.ok
                    && r.contract_revision.unwrap_or(1)
                        == contract.revision.max(1)
                    && crate::delivery::hash_regular_file_streaming(
                        path,
                        crate::MAX_ARTIFACT_BYTES,
                        None,
                    )
                    .is_ok_and(|hash| hash == r.artifact_hash)
            })
        })
}

pub(super) fn evaluate_terminal_gate(
    input: TerminalGateInput<'_>,
) -> TerminalGateVerdict {
    let TerminalGateInput {
        state,
        record,
        staged,
        session_id: id,
        pool_task_id,
        cwd,
        dependency_staging_output,
        expected_sub,
        expected_write_paths_for_post,
        dep_superseded,
        outcome,
        live_delivery_failed,
        live_verified_passed,
    } = input;
    // Shared by pre-publication validation and the final post-capture check
    // and BEFORE committing any Worker result back to Router, so an
    // unverified Office mutation is durably marked `Failed` in session
    // outcomes, live status, `work_queue`, and `WorkEventKind`.
    let (terminal_blocked, office_unverified_blocked, fallback_pool_status) =
        if dep_superseded {
            (false, false, flowy_agent_store::WorkQueueStatus::Queued)
        } else {
            match outcome {
                Ok(LoopOutcome::WaitingForUser) => (
                    false,
                    false,
                    flowy_agent_store::WorkQueueStatus::Completed,
                ),
                Ok(LoopOutcome::Aborted) => (
                    false,
                    false,
                    flowy_agent_store::WorkQueueStatus::Cancelled,
                ),
                Ok(LoopOutcome::Completed) => {
                    let rt_store_opt = match state
                        .work_pool
                        .existing_runtime_store()
                    {
                        Ok(opt) => opt,
                        Err(err) => {
                            tracing::error!(
                                target: "flowy.delivery_gate",
                                error = %err,
                                "runtime store unavailable during terminal gate; failing closed"
                            );
                            state.report_storage_error();
                            return TerminalGateVerdict {
                                terminal_blocked: true,
                                office_unverified_blocked: true,
                                fallback_pool_status:
                                    flowy_agent_store::WorkQueueStatus::Failed,
                            };
                        }
                    };
                    // Before persistence we cannot classify a turn as non-Office
                    // until the host WAL has ruled out unreported writes.
                    let wal =
                        read_turn_wal(rt_store_opt.as_deref(), pool_task_id);
                    if staged.is_some()
                        && (!matches!(&wal, Ok(Some(_))) || record.is_none())
                    {
                        return TerminalGateVerdict {
                            terminal_blocked: true,
                            office_unverified_blocked: true,
                            fallback_pool_status:
                                flowy_agent_store::WorkQueueStatus::Failed,
                        };
                    }
                    let wal = wal.unwrap_or_else(|_| {
                        tracing::warn!(target: "flowy.delivery_gate", "WAL unavailable during settlement");
                        None
                    });
                    let hint = lock(&state.latest_verify_refs)
                        .get(id)
                        .filter(|r| r.task_id.as_str() == pool_task_id)
                        .cloned();
                    let ws_root = hint.as_ref().map_or_else(
                        || cwd.to_path_buf(),
                        |h| h.workspace_root.clone(),
                    );
                    let (
                        mutated_files,
                        has_office_mutation,
                        bound_freshness,
                        verified_ok,
                    ) = record.map_or(
                        (Vec::new(), false, None, !live_delivery_failed),
                        |rec| {
                            let mutated_entries = submission_mutated_files(
                                &rec.messages,
                                expected_sub,
                            );
                            let mut office_paths: Vec<PathBuf> = Vec::new();
                            for entry in &mutated_entries {
                                if crate::handle::work::is_deterministic_office_extension(
                                    &entry.path,
                                ) {
                                    let resolved = resolve_mutated_tool_path(
                                        entry.tool,
                                        &entry.path,
                                        cwd,
                                        dependency_staging_output,
                                        expected_sub,
                                    );
                                    crate::handle::gate_trace::path(pool_task_id, &resolved, "tool");
                                    if !office_paths.iter().any(|existing| {
                                        crate::verify::report_binding::paths_match_normalized(
                                            existing, &resolved,
                                        ) || existing == &resolved
                                    }) {
                                        office_paths.push(resolved);
                                    }
                                }
                            }
                            let mut mutated: Vec<PathBuf> = mutated_entries
                                .iter()
                                .map(|entry| entry.path.clone())
                                .collect();
                            union_terminal_gate_wal_mutations(
                                wal.as_deref().unwrap_or_default(),
                                pool_task_id,
                                &mut office_paths,
                                &mut mutated,
                            );
                        // Include any expected Office deliverable present on
                        // disk inside `cwd` (from both `work_contract` and
                        // subdirectory `expected_write_paths`) so shell/script
                        // writes outside the text tools cannot
                        // slip past the host terminal verification gate.
                        let mut expected_office_rel_paths: Vec<(&str, &'static str)> =
                            Vec::new();
                        if let Some(contract) = rec.work_contract.as_ref() {
                            for item in &contract.required_items {
                                if let Some(fname) = item
                                    .filename
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    expected_office_rel_paths.push((fname, "contract"));
                                }
                            }
                        }
                        for raw in expected_write_paths_for_post {
                            let trimmed = raw.trim().trim_matches(|c| {
                                matches!(c, '"' | '\'' | '`')
                            });
                            if !trimmed.is_empty() {
                                expected_office_rel_paths.push((trimmed, "write_paths"));
                            }
                        }
                        for (fname, source) in expected_office_rel_paths {
                            if !crate::handle::guards::confined_to(cwd, fname) {
                                continue;
                            }
                            let candidate = cwd.join(fname);
                            if !crate::handle::work::is_deterministic_office_extension(
                                &candidate,
                            ) {
                                continue;
                            }
                            let Ok(meta) =
                                flowy_core::fs::symlink_metadata(&candidate)
                            else {
                                continue;
                            };
                            if !meta.file_type().is_file()
                                || meta.file_type().is_symlink()
                                || crate::handle::guards::is_windows_reparse_point(
                                    &meta,
                                )
                            {
                                continue;
                            }
                            tracing::debug!(
                                target: "flowy.delivery_gate", stage = "disk",
                                task_ref = crate::handle::gate_trace::opaque(pool_task_id),
                                relative_ref = crate::handle::gate_trace::path_ref(Path::new(fname)),
                                object_ref = crate::handle::gate_trace::path_ref(&candidate),
                                source, "expected Office file exists"
                            );
                            if !office_paths.iter().any(|existing| {
                                crate::verify::report_binding::paths_match_normalized(
                                    existing, &candidate,
                                ) || existing == &candidate
                            }) {
                                office_paths.push(candidate.clone());
                            }
                            if !mutated.iter().any(|existing| {
                                crate::verify::report_binding::paths_match_normalized(
                                    existing, &candidate,
                                ) || existing == &candidate
                            }) {
                                mutated.push(candidate);
                            }
                        }
                        if let (Some(output), Some(sub), Some(entries)) =
                            (dependency_staging_output, expected_sub, wal.as_deref())
                        {
                            super::staging_lifecycle::retire_cleaned_intermediates(
                                &mut office_paths,
                                &super::staging_lifecycle::TurnStaging {
                                    record: &rec, output, sub, entries, tools: &mutated_entries,
                                    expected: expected_write_paths_for_post,
                                },
                            );
                        }
                        if let Some(output) = dependency_staging_output
                            && matches!(rec.origin, flowy_agent_core::SessionOrigin::Home)
                            && (staged.is_some() || flowy_core::fs::is_dir(output))
                        {
                            let Ok(files) = office_outputs(output) else {
                                return (mutated, true, None, false);
                            };
                            let gate = crate::delivery::DeliveryStore::new(state.root.join("delivery"));
                            for path in files {
                                if !office_paths.iter().any(|p| {
                                    p == &path || crate::verify::report_binding::paths_match_normalized(p, &path)
                                }) && !expected_sub.is_some_and(|sub| {
                                    rejected_missing_item(&rec, sub, staged, output, &path, &gate)
                                }) {
                                    mutated.push(path.clone());
                                    office_paths.push(path);
                                }
                            }
                        }
                        let has_office = !office_paths.is_empty();
                        let sub_outcome = expected_sub.and_then(|sub| {
                            rec.submission_outcomes.get(sub)
                        });
                        let sub_partial_or_failed = sub_outcome
                            .is_some_and(|out| {
                                matches!(
                                    out,
                                    flowy_agent_core::SubmissionOutcome::Partial { .. }
                                        | flowy_agent_core::SubmissionOutcome::Failed { .. }
                                        | flowy_agent_core::SubmissionOutcome::Aborted
                                )
                            });
                        if has_office {
                            // Every mutated Office file in THIS turn MUST be
                            // individually covered by a FreshPassed bound report
                            // for `pool_task_id` or (in Home) an exact-SHA256
                            // DeliveryStore-verified commit. Never consult
                            // cross-turn `live_verified_passed` or `explicit_completed`.
                            let delivery_root =
                                state.root.join("delivery");
                            let gate_ctx =
                                crate::handle::work::OfficeGateContext {
                                    rt_store: rt_store_opt.as_deref(),
                                    pool_task_id,
                                    workspace_root: &ws_root,
                                    delivery_root: &delivery_root,
                                    artifact_store: state
                                        .artifact_store
                                        .get(),
                                    rec: &rec,
                                    expected_sub,
                                    staged,
                                };
                            let (office_freshness, all_verified) =
                                crate::handle::work::verify_all_office_mutations(
                                    &gate_ctx,
                                    &office_paths,
                                    hint.as_ref(),
                                );
                            // A verified subset is still partial. Leave its missing items
                            // to the existing Worker projection instead of rewriting it
                            // as an unverified file or promoting it to full success.
                            let committed = expected_sub.map(|sub| rec.delivery_commits.iter()
                                .any(|c| c.submission_id == sub && c.completed_successfully));
                            let verified_subset = expected_sub.is_some_and(|sub| super::committed_partial_worker(&rec,sub));
                            tracing::debug!(
                                target: "flowy.delivery_gate", stage = "office_gate",
                                task_ref = crate::handle::gate_trace::opaque(pool_task_id),
                                revision = rec.work_contract.as_ref().map(|wc| wc.revision),
                                committed, verified_subset,
                                checked_set_size = office_paths.len(),
                                live_delivery_failed, sub_partial_or_failed, all_verified,
                                "office gate outcome"
                            );
                            return (
                                mutated,
                                true,
                                office_freshness,
                                !live_delivery_failed
                                    && (!sub_partial_or_failed || verified_subset)
                                    && all_verified,
                            );
                        }
                        // Non-Office deliveries keep their existing post-turn policy.
                        if staged.is_some() {
                            return (mutated, false, None, true);
                        }
                        let non_office_freshness =
                            rt_store_opt.as_deref().and_then(
                                |rt_store| {
                                    let tid =
                                        flowy_agent_store::TaskId::new(
                                            pool_task_id,
                                        )
                                        .ok()?;
                                    let record = rt_store
                                        .latest_verify_report_for_task(
                                            &tid,
                                        )
                                        .ok()??;
                                    let artifact_path =
                                        crate::handle::work::resolve_report_artifact_path(
                                            rt_store,
                                            &record,
                                            Some(&ws_root),
                                            hint.as_ref()
                                                .filter(|h| {
                                                    h.run_id
                                                        == record.run_id
                                                })
                                                .map(|h| {
                                                    h.artifact_path
                                                        .as_path()
                                                }),
                                        )?;
                                    Some(
                                        crate::handle::work::evaluate_live_freshness(
                                            rt_store,
                                            Some(&ws_root),
                                            &record,
                                            &artifact_path,
                                        ),
                                    )
                                },
                            );
                        let bound_fresh_passed = matches!(
                            non_office_freshness,
                            Some(
                                crate::verify::report_binding::FreshnessVerdict::FreshPassed(
                                    _,
                                )
                            )
                        );
                        let explicit_completed = matches!(
                            sub_outcome,
                            Some(flowy_agent_core::SubmissionOutcome::Completed)
                        );
                        let has_durable_ok_commit = expected_sub
                            .is_some_and(|sub| {
                                rec.delivery_commits.iter().any(|c| {
                                    c.submission_id == sub
                                        && c.completed_successfully
                                })
                            });
                        let positive_signal =
                            if rec.work_contract.is_some() {
                                bound_fresh_passed
                                    || explicit_completed
                                    || has_durable_ok_commit
                                    || live_verified_passed
                                        == Some(true)
                            } else {
                                true
                            };
                        (
                            mutated,
                            false,
                            non_office_freshness,
                            !live_delivery_failed
                                && !sub_partial_or_failed
                                && positive_signal,
                        )
                    },
                );
                    let policy =
                        flowy_agent_store::HostImmutableConfig::default();
                    let verdict =
                        crate::handle::work::evaluate_host_terminal_done(
                            &mutated_files,
                            bound_freshness,
                            verified_ok,
                            has_office_mutation,
                            *policy.verification(),
                        );
                    if verdict.is_done() {
                        (
                            false,
                            false,
                            flowy_agent_store::WorkQueueStatus::Completed,
                        )
                    } else {
                        (
                            true,
                            has_office_mutation,
                            flowy_agent_store::WorkQueueStatus::Failed,
                        )
                    }
                }
                _ => (false, false, flowy_agent_store::WorkQueueStatus::Failed),
            }
        };
    TerminalGateVerdict {
        terminal_blocked,
        office_unverified_blocked,
        fallback_pool_status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_preflight_only_excludes_current_rejected_missing_items() {
        use flowy_agent_core::{RequiredDeliverable, WorkContract};

        let root =
            crate::handle::router_tests::common::temp_dir("rejected-item");
        let gate = crate::delivery::DeliveryStore::new(root.join("delivery"));
        let path = root.join("deck.pptx");
        flowy_core::fs::write(&path, b"original").unwrap();
        let record = SessionRecord {
            work_contract: Some(WorkContract {
                revision: 1,
                required_items: vec![RequiredDeliverable {
                    filename: Some("deck.pptx".into()),
                    extension: "pptx".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let other = [(
            "csv".into(),
            root.join("sales.csv").display().to_string(),
            String::new(),
        )];
        let excluded =
            |rec: &SessionRecord, items: &[(String, String, String)]| {
                rejected_missing_item(
                    rec,
                    "sub",
                    Some(items),
                    &root,
                    &path,
                    &gate,
                )
            };
        assert!(!excluded(&record, &other));
        gate.record_report(
            &path,
            vec![crate::delivery::Issue {
                code: "VALUE_MISMATCH".into(),
                field: "price".into(),
            }],
            1,
        )
        .unwrap();
        assert!(excluded(&record, &other));
        assert!(!excluded(&record, &[]));
        assert!(!excluded(
            &record,
            &[("deck".into(), path.display().to_string(), String::new())]
        ));
        let mut revised = record.clone();
        revised.work_contract.as_mut().unwrap().revision = 2;
        assert!(!excluded(&revised, &other));
        flowy_core::fs::write(&path, b"changed").unwrap();
        assert!(!excluded(&record, &other));
    }

    #[test]
    fn delivery_preflight_rejects_unreadable_wal_even_without_tool_paths() {
        let root =
            crate::handle::router_tests::common::temp_dir("wal-preflight");
        let handle = crate::handle::AgentHandle::with_config(
            root.to_path_buf(),
            crate::LlmConfig::default(),
        );
        let state = &handle.inner.state;
        let _store = state.work_pool.runtime_store().unwrap();
        let check = |task| {
            evaluate_terminal_gate(TerminalGateInput {
                state,
                record: Some(SessionRecord::default()),
                staged: Some(&[]),
                session_id: "test",
                pool_task_id: task,
                cwd: &root,
                dependency_staging_output: None,
                expected_sub: Some("sub"),
                expected_write_paths_for_post: &[],
                dep_superseded: false,
                outcome: &Ok(LoopOutcome::Completed),
                live_delivery_failed: false,
                live_verified_passed: None,
            })
        };
        assert!(!check("valid-task").terminal_blocked);
        assert!(check("").office_unverified_blocked);
    }
}
