//! Deterministic delivery-time verification for `.pptx`, `.docx`, and `.xlsx`.
//!
//! All three formats share one [`VerifyReport`] contract, one four-code anchor
//! vocabulary (`ANCHOR_MISSING`, `ANCHOR_DUPLICATE`, `ANCHOR_INVALID`,
//! `VALUE_MISMATCH`, plus L1 `STRUCTURE`), host-owned [`BriefContract`] checks,
//! and one persistence/telemetry path into [`DeliveryStore`].

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::tools::{ToolDefinition, ToolSource};
use flowy_agent_core::{ToolCallArgs, ToolExecutionResult, ToolRunContext};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::delivery::{self, DeliveryStore};
use crate::handle::now_ms;
use crate::semantic_verify::{
    SemanticContext, SemanticOutcome, probe_deck_semantics,
};

pub type VerifyFailureTracker =
    Arc<Mutex<HashMap<String, VerifyArtifactRepairState>>>;

/// Host runtime sink passed into `verify_deck` / `verify_artifact` so every
/// live verification persists a four-state `VerifyReportRecord` into the single
/// shared `RuntimeStore` and `<workspace>/.flowy/reports/<task_id>/`.
#[derive(Clone)]
pub struct BoundVerifyStore {
    pub runtime_store: Arc<flowy_agent_store::RuntimeStore>,
    pub task_id: String,
    pub report_root: PathBuf,
    pub on_persisted: Option<
        Arc<
            dyn Fn(flowy_agent_store::VerifyReportRecord, PathBuf)
                + Send
                + Sync,
        >,
    >,
}

pub const ANCHOR_MISSING: &str = "ANCHOR_MISSING";
pub const ANCHOR_DUPLICATE: &str = "ANCHOR_DUPLICATE";
pub const ANCHOR_INVALID: &str = "ANCHOR_INVALID";
pub const VALUE_MISMATCH: &str = "VALUE_MISMATCH";
pub const STRUCTURE: &str = "STRUCTURE";

/// Safety bound per decompressed XML entry inside an OOXML archive (16 MiB).
const MAX_XML_ENTRY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyIssue {
    pub code: &'static str,
    pub field: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyReport {
    pub artifact: String,
    pub anchor: &'static str,
    pub ok: bool,
    pub issues: Vec<VerifyIssue>,
}

impl VerifyReport {
    #[must_use]
    pub fn to_value_with_meta(
        &self,
        summary: &str,
        report_id: &str,
        artifact_hash: &str,
        next_action: &str,
        contract_revision: Option<u32>,
        semantic_hint: Option<&str>,
    ) -> Value {
        json!({
            "summary": summary,
            "report_id": report_id,
            "artifact": self.artifact,
            "artifact_hash": artifact_hash,
            "contract_revision": contract_revision,
            "anchor": self.anchor,
            "ok": self.ok,
            "next_action": next_action,
            "semantic_hint": semantic_hint,
            "issues": self.issues.iter().map(|issue| json!({
                "code": issue.code,
                "field": issue.field,
                "ui_key": ui_key(issue.code),
            })).collect::<Vec<_>>(),
        })
    }
}

#[must_use]
pub fn ui_key(code: &str) -> &'static str {
    match code {
        ANCHOR_MISSING => "verify.anchor_missing",
        ANCHOR_DUPLICATE => "verify.anchor_duplicate",
        ANCHOR_INVALID => "verify.anchor_invalid",
        VALUE_MISMATCH => "verify.value_mismatch",
        PROVENANCE_INVALID => "verify.provenance_invalid",
        _ => "verify.structure",
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeckAnchor {
    pub anchor: String,
    pub value: String,
}

mod contract;
mod edit;
pub use edit::validate_edit_candidate;
pub mod four_state_engine;
#[cfg(test)]
mod four_state_tests;
mod ooxml;
pub mod ooxml_spreadsheet_checks;
mod provenance;
mod repair_budget;
pub mod report_binding;
pub mod resolver;
#[cfg(test)]
mod tests;

pub use self::contract::BriefContract;
pub use self::contract::{extract_explicit_filenames, parse_deliverable_specs};
use self::ooxml::{
    VerifiedArtifact, push_unique, verify_deck_file_with_shapes,
    verify_docx_file, verify_xlsx_file,
};
use self::provenance::ProvenanceClaim;
pub use self::provenance::{
    PROVENANCE_INVALID, SAMPLE_DATA_NOTICE, provenance_warning_count,
};
pub use self::repair_budget::VerifyArtifactRepairState;
use self::repair_budget::evaluate_repair_decision;
pub use self::resolver::{
    ResolveOutcome, apply_disambiguation_selection, resolve_contract_sync,
};

/// ZIP-bomb preflight shared with Office reading.
///
/// Budgets stay in the deck verifier. Verification reports are unchanged.
pub fn preflight_ooxml_archive(bytes: &[u8]) -> Result<(), String> {
    ooxml::preflight_pptx_archive(bytes)
}

fn format_verification_summary(report: &VerifyReport) -> String {
    if report.ok {
        return "verification passed".to_owned();
    }
    if report.issues.is_empty() {
        return "verification failed".to_owned();
    }
    let mut grouped: Vec<(&'static str, Vec<&str>)> = Vec::new();
    for issue in &report.issues {
        if let Some((_, fields)) =
            grouped.iter_mut().find(|(code, _)| *code == issue.code)
        {
            fields.push(issue.field.as_str());
        } else {
            grouped.push((issue.code, vec![issue.field.as_str()]));
        }
    }
    let parts: Vec<String> = grouped
        .into_iter()
        .map(|(code, fields)| {
            let total = fields.len();
            let non_empty: Vec<&str> = fields
                .into_iter()
                .map(str::trim)
                .filter(|field| !field.is_empty())
                .collect();
            if non_empty.is_empty() {
                format!("{total}x {code}")
            } else if non_empty.len() > 3 {
                let extra = non_empty.len() - 3;
                format!(
                    "{total}x {code} ({}, +{extra} more)",
                    non_empty[..3].join(", ")
                )
            } else {
                format!("{total}x {code} ({})", non_empty.join(", "))
            }
        })
        .collect();
    format!("verification failed: {}", parts.join(", "))
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared verification finalizer keeps report, verified bytes, revision, failure budget, bound runtime store, and telemetry in one path"
)]
async fn finalize_report(
    path: &Path,
    raw_path: &str,
    report: VerifyReport,
    verified_bytes: &[u8],
    snippets: Option<&[(String, String)]>,
    extra_four_state_outcomes: &[flowy_agent_store::NamedCheckOutcome],
    provenance: &[ProvenanceClaim],
    contract_revision: Option<u32>,
    failures: Option<&VerifyFailureTracker>,
    context: &ToolRunContext,
    store: Option<&DeliveryStore>,
    bound_store: Option<&BoundVerifyStore>,
    semantic: Option<&SemanticContext>,
) -> ToolExecutionResult {
    if provenance.len() > provenance::MAX_PROVENANCE_CLAIMS {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            format!(
                "At most {} provenance claims are supported. Group fields sharing a source and retry.",
                provenance::MAX_PROVENANCE_CLAIMS
            ),
        );
    }
    let provenance_vec = provenance.to_vec();
    let cwd_owned = context.cwd.clone().map(PathBuf::from);
    let signal_clone = context.signal.clone();
    let store_owned = store.cloned();
    let bound_owned = bound_store.cloned();
    let extra_outcomes_owned = extra_four_state_outcomes.to_vec();
    let path_owned = path.to_path_buf();
    let verified_vec = verified_bytes.to_vec();
    let mut report_for_blocking = report;
    let (
        report,
        provenance_warnings,
        report_id,
        artifact_hash,
        four_state_outcomes,
    ) = tokio::task::spawn_blocking(move || {
        let provenance_eval = provenance::evaluate_provenance_with_signal(
            &provenance_vec,
            cwd_owned.as_deref(),
            Some(&signal_clone),
        );
        for issue in provenance_eval.issues {
            push_unique(
                &mut report_for_blocking.issues,
                issue.code,
                &issue.field,
            );
        }
        report_for_blocking.ok = report_for_blocking.issues.is_empty();
        let provenance_warnings = provenance_eval.warnings;
        let mut four_state_outcomes =
            four_state_engine::outcomes_from_legacy_report(
                &report_for_blocking,
            );
        if !extra_outcomes_owned.is_empty() {
            four_state_outcomes.retain(|entry| {
                !is_mirrored_four_state_outcome(entry, &extra_outcomes_owned)
            });
        }
        four_state_outcomes.extend(extra_outcomes_owned);

        let mut report_id = String::new();
        let mut artifact_hash = delivery::hash_bytes(&verified_vec);
        let verified_at_ms = now_ms();
        if let Some(store) = &store_owned {
            let issues = report_for_blocking
                .issues
                .iter()
                .map(|issue| delivery::Issue {
                    code: issue.code.to_owned(),
                    field: issue.field.clone(),
                })
                .collect();
            match store.record_report_bytes_with_revision(
                &path_owned,
                &verified_vec,
                issues,
                contract_revision,
                verified_at_ms,
            ) {
                Ok(persisted) => {
                    report_id = persisted.id;
                    artifact_hash = persisted.artifact_hash;
                }
                Err(error) => {
                    tracing::warn!(
                        target: "flowy.delivery",
                        %error,
                        path = %path_owned.display(),
                        "could not persist the verification report"
                    );
                }
            }
        }
        if let Some(bound) = &bound_owned {
            let run_id_raw = if report_id.is_empty() {
                format!("vr-{verified_at_ms}-{}", next_verify_run_seq())
            } else {
                report_id.clone()
            };
            if let (Ok(run_id), Ok(task_id)) = (
                flowy_agent_store::RunId::new(run_id_raw),
                flowy_agent_store::TaskId::new(&bound.task_id),
            ) {
                let ts_i64 = i64::try_from(verified_at_ms).unwrap_or(i64::MAX);
                match report_binding::persist_live_verify_report(
                    &bound.runtime_store,
                    &bound.report_root,
                    &path_owned,
                    &run_id,
                    &task_id,
                    four_state_outcomes.clone(),
                    ts_i64,
                ) {
                    Ok((persisted, _slot)) => {
                        if report_id.is_empty() {
                            persisted.run_id.as_str().clone_into(&mut report_id);
                        }
                        if let Some(cb) = &bound.on_persisted {
                            cb(persisted, path_owned.clone());
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flowy.verify",
                            %error,
                            path = %path_owned.display(),
                            task_id = %bound.task_id,
                            "could not persist four-state bound VerifyReportRecord"
                        );
                    }
                }
            }
        }
        (
            report_for_blocking,
            provenance_warnings,
            report_id,
            artifact_hash,
            four_state_outcomes,
        )
    })
    .await
    .unwrap_or_else(|_| {
        (
            VerifyReport {
                artifact: path.display().to_string(),
                anchor: "shape_name",
                ok: false,
                issues: vec![VerifyIssue {
                    code: STRUCTURE,
                    field: "verify_task_failed".to_owned(),
                }],
            },
            Vec::new(),
            String::new(),
            String::new(),
            Vec::new(),
        )
    });
    // Bounded <=2-round deterministic auto-repair budget from BudgetPolicyTable,
    // with unchanged-artifact busy-loop protection and strict Unknown/L3 isolation.
    let repair_decision = if let Some(tracker) = failures {
        let key = delivery::artifact_key(path);
        let mut map = tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let decision = evaluate_repair_decision(
            &report,
            &four_state_outcomes,
            &artifact_hash,
            map.entry(key).or_default(),
        );
        drop(map);
        decision
    } else {
        let mut ephemeral = VerifyArtifactRepairState::default();
        evaluate_repair_decision(
            &report,
            &four_state_outcomes,
            &artifact_hash,
            &mut ephemeral,
        )
    };
    let next_action = repair_decision.next_action;
    let artifact_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(raw_path);
    let (l3_outcome, l3_duration_ms) = if report.ok
        && let (Some(semantic_ctx), Some(extracted)) = (semantic, snippets)
        && !extracted.is_empty()
    {
        probe_deck_semantics(
            semantic_ctx,
            artifact_name,
            extracted,
            &context.signal,
        )
        .await
    } else {
        (SemanticOutcome::Skipped, 0)
    };
    let semantic_hint = l3_outcome.hint_text();
    let session_id = context.agent_id.as_deref().unwrap_or("");
    let submission_id = context.submission_id.as_deref().unwrap_or("");
    tracing::info!(
        target: "flowy.verify",
        session_id,
        root_session_id = session_id,
        submission_id,
        report_id = %report_id,
        artifact_hash = %artifact_hash,
        contract_revision = contract_revision.unwrap_or(0),
        anchor = report.anchor,
        ok = report.ok,
        next_action,
        repair_round = repair_decision.repair_round,
        max_repair_rounds = repair_decision.max_repair_rounds,
        remaining_repair_rounds = repair_decision.remaining_repair_rounds,
        repair_budget_exhausted = repair_decision.budget_exhausted,
        repair_stop_reason = repair_decision.stop_reason.unwrap_or(""),
        issue_count = report.issues.len(),
        provenance_warning_count = provenance_warning_count(&provenance_warnings),
        l3_status = l3_outcome.status_code(),
        l3_reason = l3_outcome.reason(),
        l3_issue_count = l3_outcome.issue_count(),
        l3_advisory_only = l3_outcome.is_advisory_only(),
        l3_blocks_delivery = l3_outcome.blocks_delivery(),
        l3_auto_repair = l3_outcome.may_trigger_auto_repair(),
        l3_duration_ms,
        "artifact verification completed"
    );
    let summary = format_verification_summary(&report);
    let four_state_verdict =
        four_state_engine::aggregate_outcomes(&four_state_outcomes);
    let mut value = report.to_value_with_meta(
        &summary,
        &report_id,
        &artifact_hash,
        next_action,
        contract_revision,
        semantic_hint.as_deref(),
    );
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "provenance_warnings".to_owned(),
            json!(provenance_warnings),
        );
        obj.insert(
            "four_state_verdict".to_owned(),
            json!(four_state_verdict.status_code()),
        );
        obj.insert(
            "four_state_allows_delivery".to_owned(),
            json!(four_state_verdict.allows_delivery()),
        );
        obj.insert(
            "four_state_outcomes".to_owned(),
            json!(four_state_outcomes),
        );
        obj.insert(
            "repair_round".to_owned(),
            json!(repair_decision.repair_round),
        );
        obj.insert(
            "max_repair_rounds".to_owned(),
            json!(repair_decision.max_repair_rounds),
        );
        obj.insert(
            "remaining_repair_rounds".to_owned(),
            json!(repair_decision.remaining_repair_rounds),
        );
        obj.insert(
            "repair_budget_exhausted".to_owned(),
            json!(repair_decision.budget_exhausted),
        );
        obj.insert(
            "repair_directives".to_owned(),
            json!(repair_decision.directives),
        );
        if let Some(stop_reason) = repair_decision.stop_reason {
            obj.insert("repair_stop_reason".to_owned(), json!(stop_reason));
        }
    }
    let content = serde_json::to_string(&value).unwrap_or(summary);
    ToolExecutionResult::success_text(content, value)
}

fn is_mirrored_four_state_outcome(
    legacy: &flowy_agent_store::NamedCheckOutcome,
    extras: &[flowy_agent_store::NamedCheckOutcome],
) -> bool {
    let field = legacy
        .check_name
        .split_once(':')
        .map_or(legacy.check_name.as_str(), |(_, rest)| rest);
    extras.iter().any(|extra| match &extra.outcome {
        flowy_agent_store::CheckOutcome::Pass => false,
        flowy_agent_store::CheckOutcome::Fail { code, detail } => {
            field == format!("{code}:{detail}")
        }
        flowy_agent_store::CheckOutcome::Unknown { reason } => {
            field == format!("UNKNOWN:{}:{reason}", extra.check_name)
                || field == format!("{}:{reason}", extra.check_name)
        }
        flowy_agent_store::CheckOutcome::Skipped { blocked_by, phase } => {
            field
                == format!("SKIPPED:{}:{blocked_by}:{phase}", extra.check_name)
                || field
                    == format!(
                        "{}:skipped({blocked_by},{phase})",
                        extra.check_name
                    )
        }
    })
}

fn next_verify_run_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(1);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

async fn execute_deck(
    arguments: Value,
    context: &ToolRunContext,
    store: Option<&DeliveryStore>,
    bound_store: Option<&BoundVerifyStore>,
    semantic: Option<&SemanticContext>,
    contract: Option<&BriefContract>,
    failures: Option<&VerifyFailureTracker>,
) -> ToolExecutionResult {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct VerifyDeckArgs {
        path: String,
        slides: usize,
        anchors: Vec<DeckAnchor>,
        #[serde(default)]
        provenance: Vec<ProvenanceClaim>,
    }
    let Ok(args) = serde_json::from_value::<VerifyDeckArgs>(arguments) else {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "expected path, slides and anchors",
        );
    };
    let path = match crate::pptx::resolve_confined_turn_path(
        context.cwd.as_deref(),
        context.output_root.as_deref(),
        &args.path,
    ) {
        Ok(path) => path,
        Err(error) => {
            return ToolExecutionResult::error("INVALID_PATH", error);
        }
    };
    let revision = contract.map(|c| c.revision.max(1));
    let verify_path = path.clone();
    let anchors_owned = args.anchors.clone();
    let contract_owned = contract.cloned();
    let slides = args.slides;
    let verified_result = tokio::task::spawn_blocking(move || {
        verify_deck_file_with_shapes(
            &verify_path,
            slides,
            &anchors_owned,
            contract_owned.as_ref(),
        )
    })
    .await
    .unwrap_or_else(|error| Err(format!("verify task failed: {error}")));
    match verified_result {
        Ok(verified) => {
            finalize_report(
                &path,
                &args.path,
                verified.report,
                &verified.bytes,
                Some(&verified.shapes),
                &[],
                &args.provenance,
                revision,
                failures,
                context,
                store,
                bound_store,
                semantic,
            )
            .await
        }
        Err(error) => ToolExecutionResult::error(
            "VERIFY_FAILED",
            format!("cannot verify {}: {error}", args.path),
        ),
    }
}

async fn execute_artifact(
    arguments: Value,
    context: &ToolRunContext,
    store: Option<&DeliveryStore>,
    bound_store: Option<&BoundVerifyStore>,
    semantic: Option<&SemanticContext>,
    contract: Option<&BriefContract>,
    failures: Option<&VerifyFailureTracker>,
) -> ToolExecutionResult {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct VerifyArtifactArgs {
        path: String,
        #[serde(default)]
        slides: Option<usize>,
        #[serde(default)]
        anchors: Vec<DeckAnchor>,
        #[serde(default)]
        provenance: Vec<ProvenanceClaim>,
        #[serde(default)]
        cross_file_pptx: Option<String>,
        #[serde(default)]
        cross_file_anchors:
            Vec<ooxml_spreadsheet_checks::CrossFileAmountAnchor>,
    }
    let Ok(args) = serde_json::from_value::<VerifyArtifactArgs>(arguments)
    else {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "expected path and optional slides/anchors",
        );
    };
    let path = match crate::pptx::resolve_confined_turn_path(
        context.cwd.as_deref(),
        context.output_root.as_deref(),
        &args.path,
    ) {
        Ok(path) => path,
        Err(error) => {
            return ToolExecutionResult::error("INVALID_PATH", error);
        }
    };
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    let revision = contract.map(|c| c.revision.max(1));
    if !matches!(ext.as_deref(), Some("pptx" | "docx" | "xlsx")) {
        return ToolExecutionResult::error(
            "UNSUPPORTED_FORMAT",
            format!(
                "no deterministic verifier for {}; supported: .pptx, .docx, .xlsx",
                args.path
            ),
        );
    }
    let cross_pptx_path = match args.cross_file_pptx.as_deref() {
        Some(raw) => match crate::pptx::resolve_confined_turn_path(
            context.cwd.as_deref(),
            context.output_root.as_deref(),
            raw,
        ) {
            Ok(resolved) => Some(resolved),
            Err(error) => {
                return ToolExecutionResult::error("INVALID_PATH", error);
            }
        },
        None => None,
    };
    let cross_anchors_owned = args.cross_file_anchors.clone();
    let verify_path = path.clone();
    let anchors_owned = args.anchors.clone();
    let contract_owned = contract.cloned();
    let slides = args.slides;
    let ext_owned = ext.clone();
    let result = tokio::task::spawn_blocking(move || match ext_owned.as_deref()
    {
        Some("pptx") => match slides {
            Some(slides) => verify_deck_file_with_shapes(
                &verify_path,
                slides,
                &anchors_owned,
                contract_owned.as_ref(),
            )
            .map(|verified| VerifiedArtifact {
                report: verified.report,
                bytes: verified.bytes,
                snippets: verified.shapes,
                four_state_outcomes: Vec::new(),
            }),
            None => Err(
                "pptx verification requires expected slide count (`slides`)"
                    .to_owned(),
            ),
        },
        Some("docx") => {
            verify_docx_file(&verify_path, &anchors_owned, contract_owned.as_ref())
        }
        Some("xlsx") => {
            let mut verified = verify_xlsx_file(
                &verify_path,
                &anchors_owned,
                contract_owned.as_ref(),
            )?;
            if let Some(pptx_path) = cross_pptx_path.as_deref() {
                let pptx_bytes = report_binding::read_host_verified_bytes(
                    pptx_path,
                    crate::MAX_ARTIFACT_BYTES,
                )
                .map_err(|error| error.to_string())?;
                let cross_outcomes =
                    ooxml_spreadsheet_checks::check_xlsx_pptx_amount_consistency(
                        &verified.bytes,
                        &pptx_bytes,
                        &cross_anchors_owned,
                    );
                for entry in &cross_outcomes {
                    match &entry.outcome {
                        flowy_agent_store::CheckOutcome::Pass => {}
                        flowy_agent_store::CheckOutcome::Fail {
                            code,
                            detail,
                        } => {
                            let issue_code = if code == "CROSS_FILE_XLSX_INVALID"
                                || code == "CROSS_FILE_PPTX_INVALID"
                            {
                                STRUCTURE
                            } else {
                                VALUE_MISMATCH
                            };
                            push_unique(
                                &mut verified.report.issues,
                                issue_code,
                                &format!("{code}:{detail}"),
                            );
                        }
                        flowy_agent_store::CheckOutcome::Unknown { reason } => {
                            push_unique(
                                &mut verified.report.issues,
                                ANCHOR_MISSING,
                                &format!("{}:{reason}", entry.check_name),
                            );
                        }
                        flowy_agent_store::CheckOutcome::Skipped {
                            blocked_by,
                            phase,
                        } => {
                            push_unique(
                                &mut verified.report.issues,
                                STRUCTURE,
                                &format!(
                                    "{}:skipped({blocked_by},{phase})",
                                    entry.check_name
                                ),
                            );
                        }
                    }
                }
                verified.four_state_outcomes.extend(cross_outcomes);
                verified.report.ok = verified.report.issues.is_empty();
            }
            Ok(verified)
        }
        _ => Err("unsupported format".to_owned()),
    })
    .await
    .unwrap_or_else(|error| Err(format!("verify task failed: {error}")));
    match result {
        Ok(verified) => {
            finalize_report(
                &path,
                &args.path,
                verified.report,
                &verified.bytes,
                Some(&verified.snippets),
                &verified.four_state_outcomes,
                &args.provenance,
                revision,
                failures,
                context,
                store,
                bound_store,
                semantic,
            )
            .await
        }
        Err(error) => ToolExecutionResult::error(
            "VERIFY_FAILED",
            format!("cannot verify {}: {error}", args.path),
        ),
    }
}

fn provenance_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": provenance::MAX_PROVENANCE_CLAIMS,
        "description": "Declare each data source. For a blank template with only placeholders use field=document, kind=template. Mark explicitly illustrative values as sample_data. For mixed documents also declare every factual source separately. Use model_recall for unconfirmed factual claims, user_file with path and sha256 for local sources, fetched or browser with a reference for online sources.",
        "items": {
            "type": "object",
            "properties": {
                "field": {"type": "string", "minLength": 1},
                "kind": {"type": "string", "enum": ["user_file", "fetched", "browser", "model_recall", "template", "sample_data"]},
                "path": {"type": "string"},
                "sha256": {"type": "string"},
                "note": {"type": "string"}
            },
            "required": ["field", "kind"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
pub fn definition(store: Option<DeliveryStore>) -> Arc<ToolDefinition> {
    definition_with_options(store, None, None, None)
}

#[cfg(test)]
pub fn definition_with_semantic_and_contract(
    store: Option<DeliveryStore>,
    semantic: Option<SemanticContext>,
    contract: Option<BriefContract>,
) -> Arc<ToolDefinition> {
    definition_with_options(store, semantic, contract, None)
}

#[cfg(test)]
pub fn definition_with_options(
    store: Option<DeliveryStore>,
    semantic: Option<SemanticContext>,
    contract: Option<BriefContract>,
    failures: Option<VerifyFailureTracker>,
) -> Arc<ToolDefinition> {
    definition_with_bound_store(store, None, semantic, contract, failures)
}

pub fn definition_with_bound_store(
    store: Option<DeliveryStore>,
    bound_store: Option<BoundVerifyStore>,
    semantic: Option<SemanticContext>,
    contract: Option<BriefContract>,
    failures: Option<VerifyFailureTracker>,
) -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "verify_deck",
        "Verify a generated deck before delivery. Checks host brief constraints, L1 per-slide title/body completeness, slide count, and each named shape against the expected text. Include every non-empty shape anchor (for create_deck outputs: S0-title, S0-body, S1-title, S1-body, where slide 0 title is title and slide i>0 title is '{title} · {i+1}') with the exact text passed to create_deck. Returns ok, next_action ('publish' | 'rerender_once' | 'repair_and_reverify' | 'clarify_or_rebuild'), repair_round/remaining_repair_rounds/repair_directives, and ANCHOR_MISSING / ANCHOR_DUPLICATE / ANCHOR_INVALID / VALUE_MISMATCH / STRUCTURE issues; when ok is true and next_action is 'publish', proceed to publish_file (provenance_warnings are advisory only). A failed report is not a tool error.",
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "minLength": 1},
                "slides": {"type": "integer", "minimum": 1},
                "anchors": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "anchor": {"type": "string", "minLength": 1},
                            "value": {"type": "string"}
                        },
                        "required": ["anchor", "value"],
                        "additionalProperties": false
                    }
                },
                "provenance": provenance_schema()
            },
            "required": ["path", "slides", "anchors"],
            "additionalProperties": false
        }),
        move |args: ToolCallArgs, context: ToolRunContext| {
            let store = store.clone();
            let bound_store = bound_store.clone();
            let semantic = semantic.clone();
            let contract = contract.clone();
            let failures = failures.clone();
            Box::pin(async move {
                execute_deck(
                    args.arguments,
                    &context,
                    store.as_ref(),
                    bound_store.as_ref(),
                    semantic.as_ref(),
                    contract.as_ref(),
                    failures.as_ref(),
                )
                .await
            })
        },
    )
    .with_read_only(true)
    .with_source(ToolSource::Host))
}

#[cfg(test)]
pub fn artifact_definition(
    store: Option<DeliveryStore>,
    contract: Option<BriefContract>,
) -> Arc<ToolDefinition> {
    artifact_definition_with_bound_store(store, None, None, contract, None)
}

pub fn artifact_definition_with_bound_store(
    store: Option<DeliveryStore>,
    bound_store: Option<BoundVerifyStore>,
    semantic: Option<SemanticContext>,
    contract: Option<BriefContract>,
    failures: Option<VerifyFailureTracker>,
) -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "verify_artifact",
        "Verify a generated .docx, .xlsx, or .pptx artifact before calling publish_file. Checks OOXML structure, non-empty content, host brief constraints, and required non-empty anchors (Word bookmark names for .docx; row_key, 'row_key:ColumnHeader', 'Sheet1!B2', or cell ref like 'B2' for .xlsx; shape names + slides for .pptx). Returns ok, next_action ('publish' | 'rerender_once' | 'repair_and_reverify' | 'clarify_or_rebuild'), and repair_round/remaining_repair_rounds/repair_directives; persists a delivery gate report and a failed report is not a tool error.",
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "minLength": 1},
                "slides": {"type": "integer", "minimum": 1},
                "anchors": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "anchor": {"type": "string", "minLength": 1},
                            "value": {"type": "string"}
                        },
                        "required": ["anchor", "value"],
                        "additionalProperties": false
                    }
                },
                "provenance": provenance_schema(),
                "cross_file_pptx": {"type": "string", "minLength": 1},
                "cross_file_anchors": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": {"type": "string", "minLength": 1},
                            "xlsx_anchor": {"type": "string", "minLength": 1},
                            "pptx_shape": {"type": "string", "minLength": 1}
                        },
                        "required": ["label", "xlsx_anchor", "pptx_shape"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["path", "anchors"],
            "additionalProperties": false
        }),
        move |args: ToolCallArgs, context: ToolRunContext| {
            let store = store.clone();
            let bound_store = bound_store.clone();
            let semantic = semantic.clone();
            let contract = contract.clone();
            let failures = failures.clone();
            Box::pin(async move {
                execute_artifact(
                    args.arguments,
                    &context,
                    store.as_ref(),
                    bound_store.as_ref(),
                    semantic.as_ref(),
                    contract.as_ref(),
                    failures.as_ref(),
                )
                .await
            })
        },
    )
    .with_read_only(true)
    .with_source(ToolSource::Host))
}
