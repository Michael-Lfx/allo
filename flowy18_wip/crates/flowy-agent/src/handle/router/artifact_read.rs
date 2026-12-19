//! Restricted committed-deliverable reading and inline chat paste projection.

use std::collections::BTreeSet;

use flowy_agent_core::{Engine, OutboundContextScope, SessionRecord};
use serde_json::{Value, json};

use super::space_state;
use super::{ChildWorkState, ChildWorkSummary};
use crate::handle::{AgentRuntime, now_ms};

const MAX_INLINE_FULL_TEXT_BYTES: usize = 64 * 1024;

/// Child Work summaries and conversation automations for `query_work_status`,
/// or a tool error code with its message.
pub(super) type WorkStatusResult = Result<Value, (&'static str, String)>;

#[derive(Clone, Debug)]
struct VerifiedReadableArtifact {
    work_id: String,
    artifact_id: String,
    display_name: String,
    extension: String,
    media_type: Option<String>,
    size_bytes: u64,
    contract_revision: Option<u32>,
}

impl VerifiedReadableArtifact {
    fn meta_json(&self) -> Value {
        json!({
            "work_id": self.work_id,
            "artifact_id": self.artifact_id,
            "display_name": self.display_name,
            "extension": self.extension,
            "media_type": self.media_type,
            "size_bytes": self.size_bytes,
            "contract_revision": self.contract_revision,
        })
    }
}

fn artifact_display_name_and_ext(
    rec: &crate::artifact_store::ArtifactRecord,
) -> (String, String) {
    let name = if rec.manifest.receipt.display_name.trim().is_empty() {
        rec.manifest.original_basename.clone()
    } else {
        rec.manifest.receipt.display_name.clone()
    };
    let ext = std::path::Path::new(&name)
        .extension()
        .and_then(|s| s.to_str())
        .or_else(|| {
            std::path::Path::new(&rec.manifest.original_basename)
                .extension()
                .and_then(|s| s.to_str())
        })
        .unwrap_or("")
        .to_ascii_lowercase();
    (name, ext)
}

pub(super) fn deliverable_metadata_json(
    store: Option<&crate::artifact_store::ArtifactStore>,
    artifact_ids: &[String],
    contract_revision: Option<u32>,
) -> Vec<Value> {
    let Some(store) = store else {
        return Vec::new();
    };
    artifact_ids
        .iter()
        .filter_map(|aid| {
            let rec = store.get(aid).ok().flatten()?;
            if !rec.available
                || rec.corrupt
                || !matches!(
                    rec.manifest.publication_state,
                    crate::artifact_store::PublicationState::Committed
                )
                || rec.manifest.superseded
                || rec.preference.trashed_at_ms.is_some()
            {
                return None;
            }
            let (display_name, extension) = artifact_display_name_and_ext(&rec);
            Some(json!({
                "artifact_id": aid,
                "display_name": display_name,
                "extension": extension,
                "media_type": rec.manifest.receipt.media_type,
                "size_bytes": rec.manifest.receipt.size_bytes,
                "contract_revision": contract_revision,
            }))
        })
        .collect()
}

fn artifact_read_scope(
    router: &SessionRecord,
    followup_origin: Option<&str>,
    requested_work: Option<&str>,
    allowed_work_ids: &BTreeSet<String>,
    turn_scope: &OutboundContextScope,
) -> (BTreeSet<String>, Option<String>) {
    if let Some(work_id) = requested_work {
        if allowed_work_ids.contains(work_id) {
            return (BTreeSet::from([work_id.to_owned()]), None);
        }
        return (BTreeSet::new(), None);
    }
    let origins =
        crate::handle::work_events::visible_user_message_origins(router);
    let end = followup_origin
        .and_then(|id| origins.iter().position(|origin| origin == id))
        .unwrap_or(origins.len());
    // Only the latest question in the active scope that actually dispatched
    // work can be the implicit source. A missing report must never fall back
    // to an older one or a different project scope.
    for origin in origins[..end].iter().rev() {
        if space_state::message_recorded_scope_mismatch(
            router, origin, turn_scope,
        ) {
            continue;
        }
        let works: BTreeSet<_> = router
            .dispatch_requests
            .values()
            .filter(|dispatch| {
                dispatch.origin_message_id.as_ref() == Some(origin)
                    && allowed_work_ids.contains(&dispatch.worker_id)
            })
            .map(|dispatch| dispatch.worker_id.clone())
            .collect();
        if !works.is_empty() {
            return (works, Some(origin.clone()));
        }
    }
    (BTreeSet::new(), None)
}

fn collect_verified_readable_artifacts(
    engine: &Engine,
    store: Option<&crate::artifact_store::ArtifactStore>,
    router: &SessionRecord,
    work_ids: &BTreeSet<String>,
    source_origin: Option<&str>,
    turn_scope: &OutboundContextScope,
) -> Vec<VerifiedReadableArtifact> {
    let Some(store) = store else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_aids = BTreeSet::new();
    for worker in engine.child_sessions(&router.id) {
        if worker.root_session_id.as_deref() != Some(router.id.as_str())
            || !work_ids.contains(&worker.id)
            || !space_state::session_record_matches_scope(&worker, turn_scope)
        {
            continue;
        }
        let latest_sub =
            crate::handle::work::latest_session_submission_id(&worker);
        let contract_revision = [
            worker.active_task_version,
            latest_sub
                .as_deref()
                .and_then(|s| worker.submission_revisions.get(s).copied()),
            worker.work_contract.as_ref().map(|c| c.revision),
        ]
        .into_iter()
        .flatten()
        .max();
        let scope_to_active_version = !worker.revision_ledger.is_empty()
            || contract_revision.is_some_and(|v| v > 1);
        let verified =
            crate::handle::work_events::verify_submission_deliverables(
                &worker,
                Some(store),
                None,
                contract_revision,
                scope_to_active_version,
                false,
            );
        for aid in verified.delivered_artifact_ids {
            if let Some(origin) = source_origin
                && !router.question_results.iter().any(|result| {
                    result.origin_message_id.as_deref() == Some(origin)
                        && result.worker_id == worker.id
                        && contract_revision
                            .is_none_or(|rev| result.contract_revision == rev)
                        && result.artifact_ids.contains(&aid)
                })
            {
                continue;
            }
            if !seen_aids.insert(aid.clone()) {
                continue;
            }
            let Ok(Some(rec)) = store.get(&aid) else {
                continue;
            };
            if rec.manifest.receipt.session_id != worker.id
                || !rec.available
                || rec.corrupt
                || !matches!(
                    rec.manifest.publication_state,
                    crate::artifact_store::PublicationState::Committed
                )
                || rec.manifest.superseded
                || rec.preference.trashed_at_ms.is_some()
            {
                continue;
            }
            let (display_name, extension) = artifact_display_name_and_ext(&rec);
            out.push(VerifiedReadableArtifact {
                work_id: worker.id.clone(),
                artifact_id: aid,
                display_name,
                extension,
                media_type: rec.manifest.receipt.media_type,
                size_bytes: rec.manifest.receipt.size_bytes,
                contract_revision,
            });
        }
    }
    out
}

fn is_inline_readable_text(cand: &VerifiedReadableArtifact) -> bool {
    let text_ext = matches!(
        cand.extension.as_str(),
        "md" | "markdown"
            | "txt"
            | "log"
            | "csv"
            | "tsv"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "html"
            | "htm"
    );
    text_ext && cand.size_bytes <= MAX_INLINE_FULL_TEXT_BYTES as u64
}

pub(super) struct RestrictedReadInput<'a> {
    pub(super) router_id: &'a str,
    pub(super) filter_work_id: Option<&'a str>,
    pub(super) req_artifact_id: Option<&'a str>,
    pub(super) req_key: &'a str,
    pub(super) origin_message_id: Option<String>,
    pub(super) works: &'a [ChildWorkSummary],
    pub(super) turn_scope: &'a OutboundContextScope,
}

fn persist_paste_result(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    record: flowy_agent_core::QuestionResultRecord,
) -> Result<bool, (&'static str, String)> {
    let inserted = engine
        .record_question_result(router_id, record.clone())
        .map_err(|error| ("ARTIFACT_RESULT_SAVE_FAILED", error.to_string()))?;
    if inserted {
        harness.state.stream_changed(router_id);
    } else if !engine
        .with_session(router_id, |session| {
            session.question_results.iter().any(|saved| {
                saved.result_key == record.result_key
                    && saved.origin_message_id == record.origin_message_id
                    && saved.contract_revision == record.contract_revision
                    && saved.body == record.body
                    && saved.artifact_ids == record.artifact_ids
            })
        })
        .unwrap_or(false)
    {
        return Err((
            "ARTIFACT_RESULT_SAVE_FAILED",
            "result was not recorded".to_owned(),
        ));
    }
    Ok(inserted)
}

fn record_paste_no_text(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    req_key: &str,
    origin_message_id: Option<String>,
) -> WorkStatusResult {
    let rec = flowy_agent_core::QuestionResultRecord {
        result_key: format!("paste:{req_key}:none"),
        origin_message_id,
        worker_id: "paste:none".to_owned(),
        worker_title: String::new(),
        receipt_id: None,
        attempt_id: None,
        submission_id: None,
        contract_revision: 1,
        body: "chat.no_full_text_available".to_owned(),
        sources: Vec::new(),
        data_timestamp: None,
        missing_items: Vec::new(),
        artifact_ids: Vec::new(),
        is_error: false,
        updated_at_ms: now_ms(),
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    persist_paste_result(harness, engine, router_id, rec)?;
    Ok(json!({
        "delivery_mode": "none",
        "pasted_to_chat": true,
        "localized_key": "chat.no_full_text_available",
        "message": "这次没有生成可用的简报，目前没有全文可贴。",
    }))
}

pub(super) fn handle_restricted_artifact_read(
    harness: &AgentRuntime,
    engine: &Engine,
    input: RestrictedReadInput<'_>,
) -> Result<Value, (&'static str, String)> {
    let store = harness.state.artifact_store.get();
    let router = engine.session(input.router_id).ok_or_else(|| {
        (
            "ARTIFACT_NOT_ACCESSIBLE",
            "conversation is unavailable".to_owned(),
        )
    })?;
    let allowed_work_ids: BTreeSet<String> =
        input.works.iter().map(|w| w.work_id.clone()).collect();
    let (source_works, source_origin) = artifact_read_scope(
        &router,
        input.origin_message_id.as_deref(),
        input.filter_work_id,
        &allowed_work_ids,
        input.turn_scope,
    );
    let candidates = collect_verified_readable_artifacts(
        engine,
        store,
        &router,
        &source_works,
        source_origin.as_deref(),
        input.turn_scope,
    );
    let selected: Option<VerifiedReadableArtifact> = if let Some(wanted) =
        input.req_artifact_id
    {
        let found = candidates
                .into_iter()
                .find(|c| c.artifact_id == wanted)
                .ok_or_else(|| {
                    (
                        "ARTIFACT_NOT_ACCESSIBLE",
                        format!(
                            "artifact `{wanted}` is missing, corrupt, superseded, stale, or not owned by this conversation/task"
                        ),
                    )
                })?;
        Some(found)
    } else {
        if candidates.len() >= 2 {
            let ids: Vec<String> =
                candidates.iter().map(|c| c.artifact_id.clone()).collect();
            let meta: Vec<Value> = candidates
                .iter()
                .map(VerifiedReadableArtifact::meta_json)
                .collect();
            let rev = candidates
                .iter()
                .filter_map(|c| c.contract_revision)
                .max()
                .unwrap_or(1);
            let rec = flowy_agent_core::QuestionResultRecord {
                result_key: format!("paste:{}:candidates", input.req_key),
                origin_message_id: input.origin_message_id,
                worker_id: "paste:candidates".to_owned(),
                worker_title: String::new(),
                receipt_id: None,
                attempt_id: None,
                submission_id: None,
                contract_revision: rev,
                body: "chat.choose_file_preview_prompt".to_owned(),
                sources: Vec::new(),
                data_timestamp: None,
                missing_items: Vec::new(),
                artifact_ids: ids,
                is_error: false,
                updated_at_ms: now_ms(),
                legacy_fallback: false,
                delivered_to_chat: true,
                delivered_via_router_message: false,
                delivered_router_message_id: None,
                summary_body: None,
                summary_contract_revision: None,
                summary_result_keys: Vec::new(),
            };
            persist_paste_result(harness, engine, input.router_id, rec)?;
            return Ok(json!({
                "delivery_mode": "preview_cards",
                "pasted_to_chat": true,
                "localized_key": "chat.choose_file_preview_prompt",
                "candidate_count": meta.len(),
                "candidates": meta,
            }));
        }
        candidates.into_iter().next()
    };

    let Some(cand) = selected else {
        let any_active = input.works.iter().any(|w| {
            source_works.contains(&w.work_id)
                && matches!(
                    w.state,
                    ChildWorkState::Running
                        | ChildWorkState::Queued
                        | ChildWorkState::Retrying
                        | ChildWorkState::Verifying
                        | ChildWorkState::AwaitingApproval
                        | ChildWorkState::Stopping
                )
        });
        if any_active {
            return Ok(json!({
                "delivery_mode": "in_progress",
                "pasted_to_chat": false,
            }));
        }
        return record_paste_no_text(
            harness,
            engine,
            input.router_id,
            input.req_key,
            input.origin_message_id,
        );
    };

    let original_text = if is_inline_readable_text(&cand) {
        let bytes = store
            .ok_or_else(|| {
                (
                    "ARTIFACT_NOT_ACCESSIBLE",
                    "artifact store unavailable".to_owned(),
                )
            })?
            .read_chat_payload(
                &cand.artifact_id,
                MAX_INLINE_FULL_TEXT_BYTES as u64,
            )
            .map_err(|err| ("ARTIFACT_NOT_ACCESSIBLE", err.to_string()))?;
        if bytes.contains(&0) {
            None
        } else {
            String::from_utf8(bytes).ok()
        }
    } else {
        None
    };
    if let Some(raw_text) = original_text {
        if raw_text.trim().is_empty() {
            return record_paste_no_text(
                harness,
                engine,
                input.router_id,
                input.req_key,
                input.origin_message_id,
            );
        }
        let rec = flowy_agent_core::QuestionResultRecord {
            result_key: format!("paste:{}:{}", input.req_key, cand.artifact_id),
            origin_message_id: input.origin_message_id,
            worker_id: cand.work_id.clone(),
            worker_title: String::new(),
            receipt_id: None,
            attempt_id: None,
            submission_id: None,
            contract_revision: cand.contract_revision.unwrap_or(1),
            body: raw_text,
            sources: Vec::new(),
            data_timestamp: None,
            missing_items: Vec::new(),
            artifact_ids: Vec::new(),
            is_error: false,
            updated_at_ms: now_ms(),
            legacy_fallback: false,
            delivered_to_chat: true,
            delivered_via_router_message: false,
            delivered_router_message_id: None,
            summary_body: None,
            summary_contract_revision: None,
            summary_result_keys: Vec::new(),
        };
        let inserted =
            persist_paste_result(harness, engine, input.router_id, rec)?;
        return Ok(json!({
            "delivery_mode": "inline_markdown",
            "pasted_to_chat": true,
            "deduplicated": !inserted,
            "artifact": cand.meta_json(),
        }));
    }

    let rec = flowy_agent_core::QuestionResultRecord {
        result_key: format!("paste:{}:{}", input.req_key, cand.artifact_id),
        origin_message_id: input.origin_message_id,
        worker_id: cand.work_id.clone(),
        worker_title: String::new(),
        receipt_id: None,
        attempt_id: None,
        submission_id: None,
        contract_revision: cand.contract_revision.unwrap_or(1),
        body: format!(
            "chat.full_text_truncated_open_file:{}",
            cand.display_name
        ),
        sources: Vec::new(),
        data_timestamp: None,
        missing_items: Vec::new(),
        artifact_ids: vec![cand.artifact_id.clone()],
        is_error: false,
        updated_at_ms: now_ms(),
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    let inserted = persist_paste_result(harness, engine, input.router_id, rec)?;
    Ok(json!({
        "delivery_mode": "open_original_card",
        "pasted_to_chat": true,
        "deduplicated": !inserted,
        "localized_key": "chat.full_text_truncated_open_file",
        "artifact": cand.meta_json(),
    }))
}
