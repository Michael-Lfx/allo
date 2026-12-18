//! Explicit, host-owned artifact publishing tool.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::tools::{ToolDefinition, ToolSource};
use flowy_agent_core::{
    ContentBlock, SessionOrigin, ToolCallArgs, ToolExecutionResult,
    ToolRunContext,
};
use serde::Deserialize;
use serde_json::json;

use crate::artifact_store::{ArtifactStore, PrepareArtifact};
use crate::delivery::DeliveryStore;
use crate::handle::now_ms;
use crate::local_path::{
    has_unc_or_device_prefix, strip_verbatim_prefix, strip_verbatim_prefix_str,
};

const PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR: &str = "Path must be inside this turn's output directory (pass the relative filename such as 'report.pptx').";
const PUBLISH_SYMLINK_REJECTED_ERROR: &str = "Refusing to publish through a symbolic link or directory junction (pass a regular file inside this turn's output directory).";

fn same_path_component(a: &Component<'_>, b: &Component<'_>) -> bool {
    match (a, b) {
        (Component::RootDir, Component::RootDir) => true,
        (Component::Prefix(pa), Component::Prefix(pb)) => {
            if cfg!(windows) {
                pa.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&pb.as_os_str().to_string_lossy())
            } else {
                pa.as_os_str() == pb.as_os_str()
            }
        }
        (Component::Normal(sa), Component::Normal(sb)) => {
            if cfg!(windows) {
                sa == sb
                    || sa
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&sb.to_string_lossy())
            } else {
                sa == sb
            }
        }
        _ => false,
    }
}

fn strip_strict_descendant_prefix(path: &Path, root: &Path) -> Option<String> {
    let root_comps: Vec<Component<'_>> = root
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    let path_comps: Vec<Component<'_>> = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    if root_comps.is_empty() || path_comps.len() <= root_comps.len() {
        return None;
    }
    for (r, p) in root_comps.iter().zip(path_comps.iter()) {
        if !same_path_component(r, p) {
            return None;
        }
    }
    let mut parts = Vec::with_capacity(path_comps.len() - root_comps.len());
    for comp in &path_comps[root_comps.len()..] {
        match comp {
            Component::Normal(seg) => {
                let text = seg.to_str()?;
                if text.is_empty() {
                    return None;
                }
                parts.push(text);
            }
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn canonicalize_existing_or_parent(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = flowy_core::fs::canonicalize(path) {
        return Some(strip_verbatim_prefix(&canon));
    }
    let parent = path.parent()?;
    let file_name = path.file_name()?;
    let canon_parent = flowy_core::fs::canonicalize(parent).ok()?;
    Some(strip_verbatim_prefix(&canon_parent).join(file_name))
}

/// Single-source path normalizer for `publish_file` (shared with
/// `handle/submit.rs` so tool execution and host terminal gating never diverge).
///
/// Accepts relative filenames inside `output_root` (including optional `./` and
/// `outputs/<submission_id>/` prefixes) as well as absolute paths that strictly
/// lie inside `output_root` (including Windows mixed-case, `/` vs `\`, and
/// `\\?\<drive>:\...` verbatim forms). Fails closed on empty paths, NUL bytes,
/// `..` traversal, UNC/device namespaces, sibling `outputs/<other>/` paths,
/// reserved Windows device names, and symlinks / NTFS junctions.
pub fn normalize_publish_relative_path(
    raw: &str,
    output_root: &Path,
    submission_id: &str,
) -> Result<String, &'static str> {
    let trimmed_raw = raw.trim();
    if trimmed_raw.is_empty()
        || trimmed_raw.contains('\0')
        || trimmed_raw.contains("://")
        || has_unc_or_device_prefix(trimmed_raw)
    {
        return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
    }

    let unverbatim = strip_verbatim_prefix_str(trimmed_raw);
    let slash_view = unverbatim.replace('\\', "/");
    if slash_view.split('/').any(|seg| seg == "..")
        || Path::new(&unverbatim)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || crate::handle::has_reserved_device_component(Path::new(&unverbatim))
        || crate::handle::has_reserved_device_component(Path::new(&slash_view))
    {
        return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
    }

    let candidate_path = Path::new(&unverbatim);
    let raw_rel = if candidate_path.is_absolute() {
        let clean_out = strip_verbatim_prefix(output_root);
        let canon_out = flowy_core::fs::canonicalize(output_root)
            .ok()
            .map(|p| strip_verbatim_prefix(&p));

        let stripped =
            strip_strict_descendant_prefix(candidate_path, &clean_out)
                .or_else(|| {
                    canon_out.as_deref().and_then(|co| {
                        strip_strict_descendant_prefix(candidate_path, co)
                    })
                })
                .or_else(|| {
                    if flowy_core::persistence::ensure_no_symlink_components(
                        candidate_path,
                    )
                    .is_err()
                    {
                        return None;
                    }
                    let resolved =
                        canonicalize_existing_or_parent(candidate_path)?;
                    canon_out
                        .as_deref()
                        .and_then(|co| {
                            strip_strict_descendant_prefix(&resolved, co)
                        })
                        .or_else(|| {
                            strip_strict_descendant_prefix(
                                &resolved, &clean_out,
                            )
                        })
                });
        let Some(rel) = stripped else {
            return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
        };
        rel
    } else {
        let mut trimmed = slash_view.as_str();
        while let Some(rest) = trimmed.strip_prefix("./") {
            trimmed = rest;
        }
        if !submission_id.is_empty() {
            // An approval resume has a new commit ID but retains its parked
            // staging directory. Only that directory's prefix is valid.
            let staging_id = output_root
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| name.starts_with("submission-"))
                .unwrap_or(submission_id);
            let expected_prefix = format!("outputs/{staging_id}/");
            if let Some(rest) = trimmed.strip_prefix(&expected_prefix) {
                trimmed = rest;
            }
        }
        trimmed.to_owned()
    };

    let rel_path = Path::new(&raw_rel);
    let mut safe_segments = Vec::new();
    for component in rel_path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let Some(text) = seg.to_str() else {
                    return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
                };
                if text.is_empty() {
                    return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
                }
                safe_segments.push(text);
            }
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir => {
                return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
            }
        }
    }
    if safe_segments.is_empty() {
        return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
    }
    let normalized_rel = safe_segments.join("/");
    let normalized_path = Path::new(&normalized_rel);
    if normalized_rel.trim().is_empty()
        || normalized_rel.contains('\0')
        || crate::handle::has_reserved_device_component(normalized_path)
        || !crate::handle::confined_to(output_root, &normalized_rel)
    {
        return Err(PUBLISH_OUTSIDE_OUTPUT_DIR_ERROR);
    }
    let candidate = output_root.join(normalized_path);
    if flowy_core::persistence::ensure_no_symlink_components(&candidate)
        .is_err()
    {
        return Err(PUBLISH_SYMLINK_REJECTED_ERROR);
    }
    Ok(normalized_rel)
}

/// `(delivery_id, artifact_path, sha256)` entries staged during one turn so
/// the host can abort unresolved `deliver_intent` records if the turn ends
/// without producing a durable `DeliveryCommit`.
pub type StagedIntentLog = Arc<Mutex<Vec<(String, String, String)>>>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishArgs {
    path: String,
    delivery_key: String,
    #[serde(default)]
    display_name: Option<String>,
}

fn publish_error(
    code: &'static str,
    ui_key: &'static str,
    message: &'static str,
) -> ToolExecutionResult {
    let content = json!({
        "status": "error",
        "code": code,
        "message": message,
        "ui_key": ui_key,
    })
    .to_string();
    ToolExecutionResult::Error {
        message: message.into(),
        code: code.into(),
        content: vec![ContentBlock::text(content)],
    }
}

#[cfg(test)]
pub fn definition(
    store: ArtifactStore,
    gate: Option<DeliveryStore>,
) -> Arc<ToolDefinition> {
    definition_with_revision(store, gate, None, None)
}

pub fn definition_with_revision(
    store: ArtifactStore,
    gate: Option<DeliveryStore>,
    expected_contract_revision: Option<u32>,
    staged_intents: Option<StagedIntentLog>,
) -> Arc<ToolDefinition> {
    Arc::new(
        ToolDefinition::new(
            "publish_file",
            "Publish one file created in the current turn's output directory. This snapshots the file for the conversation and library; it does not generate files. Only call after the requested file is complete. A successful call stages the file; final delivery is confirmed after the whole turn is saved.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "minLength": 1, "description": "Path relative to this turn's output directory."},
                    "delivery_key": {"type": "string", "minLength": 1, "maxLength": 128, "description": "Stable slot name for retries in this turn."},
                    "display_name": {"type": "string", "maxLength": 255, "description": "Optional safe display name; the source extension is preserved."}
                },
                "required": ["path", "delivery_key"],
                "additionalProperties": false
            }),
            move |args: ToolCallArgs, context: ToolRunContext| {
                let store = store.clone();
                let gate = gate.clone();
                let staged_intents = staged_intents.clone();
                Box::pin(async move {
                    if context.signal.is_cancelled() {
                        return publish_error("CANCELLED", "chat.publish.cancelled", "File publication was cancelled.");
                    }
                    if context.session_origin != SessionOrigin::Home {
                        return publish_error("PUBLISH_SCOPE", "chat.publish.home_only", "Only Home conversations can publish files.");
                    }
                    if !context.artifact_delivery_available {
                        return publish_error("PUBLISH_CONTEXT", "chat.publish.unavailable", "File delivery is unavailable.");
                    }
                    let Some(session_id) = context.agent_id.clone() else {
                        return publish_error("PUBLISH_CONTEXT", "chat.publish.context", "This turn cannot publish files.");
                    };
                    let Some(submission_id) = context.submission_id.clone() else {
                        return publish_error("PUBLISH_CONTEXT", "chat.publish.context", "This turn cannot publish files.");
                    };
                    let Some(output_root) = context.output_root.clone() else {
                        return publish_error("PUBLISH_CONTEXT", "chat.publish.context", "This turn cannot publish files.");
                    };
                    let parsed: PublishArgs = match serde_json::from_value(args.arguments.clone()) {
                        Ok(parsed) => parsed,
                        Err(error) => {
                            tracing::warn!(%error, "publish_file received invalid arguments");
                            return publish_error("INVALID_ARGS", "chat.publish.invalid_args", "The file publication request was invalid.");
                        }
                    };
                    if context.signal.is_cancelled() {
                        return publish_error("CANCELLED", "chat.publish.cancelled", "File publication was cancelled.");
                    }
                    let normalized_path = match normalize_publish_relative_path(
                        &parsed.path,
                        &output_root,
                        &submission_id,
                    ) {
                        Ok(rel) => rel,
                        Err(message) => {
                            return publish_error(
                                "PUBLISH_FAILED",
                                "chat.publish.failed",
                                message,
                            );
                        }
                    };
                    // The parsed-write importer identifies sources relative to
                    // the session workspace, while publish_file resolves them
                    // inside this turn's output directory.
                    let source_relative_path = output_root
                        .parent()
                        .and_then(Path::parent)
                        .and_then(|workspace_root| {
                            output_root.strip_prefix(workspace_root).ok()
                        })
                        .map_or_else(
                            || normalized_path.clone(),
                            |relative| {
                                relative
                                    .join(Path::new(&normalized_path))
                                    .to_string_lossy()
                                    .replace('\\', "/")
                            },
                        );
                    let prepare_args = PrepareArtifact {
                        source_root: output_root.clone(),
                        relative_path: normalized_path.clone(),
                        source_relative_path,
                        conversation_import: false,
                        session_id: session_id.clone(),
                        submission_id: submission_id.clone(),
                        tool_call_id: args.call_id,
                        delivery_key: parsed.delivery_key,
                        display_name: parsed.display_name,
                        origin: context.session_origin,
                    };
                    let gate_clone = gate.clone();
                    let store_clone = store.clone();
                    let output_root_clone = output_root.clone();
                    let normalized_clone = normalized_path.clone();
                    let session_id_clone = session_id.clone();
                    let submission_id_clone = submission_id.clone();
                    let signal_clone = context.signal.clone();
                    let staged_log = staged_intents.clone();
                    tokio::task::spawn_blocking(move || {
                        let (receipt, staged_intent) =
                            if let Some(gate) = &gate_clone {
                                let artifact =
                                    output_root_clone.join(&normalized_clone);
                                match gate.stage_with_revision(
                                    &artifact,
                                    false,
                                    expected_contract_revision,
                                    now_ms(),
                                    |checked_bytes| {
                                        let expected_hash =
                                            crate::delivery::hash_bytes(
                                                checked_bytes,
                                            );
                                        let receipt =
                                            store_clone.prepare(prepare_args)?;
                                        if receipt.sha256 != expected_hash {
                                            return Err(std::io::Error::new(
                                                std::io::ErrorKind::InvalidData,
                                                "DELIVERY_ARTIFACT_CHANGED",
                                            ));
                                        }
                                        Ok(receipt)
                                    },
                                ) {
                                    Ok(result) => {
                                        if let Some(reason) =
                                            result.outcome.blocked
                                        {
                                            tracing::info!(
                                                target: "flowy.delivery",
                                                session_id = %session_id_clone,
                                                root_session_id = %session_id_clone,
                                                submission_id = %submission_id_clone,
                                                delivery_id = %result.outcome.delivery_id,
                                                code = reason.code(),
                                                path = %artifact.display(),
                                                "publish_file blocked by the delivery gate"
                                            );
                                            return publish_error(
                                                reason.code(),
                                                "chat.publish.not_verified",
                                                "This file has not passed verification.",
                                            );
                                        }
                                        let Some(receipt) = result.value else {
                                            return publish_error(
                                                "PUBLISH_FAILED",
                                                "chat.publish.failed",
                                                "Couldn't publish the file.",
                                            );
                                        };
                                        tracing::info!(
                                            target: "flowy.delivery",
                                            session_id = %session_id_clone,
                                            root_session_id = %session_id_clone,
                                            submission_id = %submission_id_clone,
                                            delivery_id = %result.outcome.delivery_id,
                                            artifact_id = %receipt.artifact_id,
                                            sha256 = %receipt.sha256,
                                            exemption_code = result.outcome.exemption_code.unwrap_or(""),
                                            "publish_file staged through delivery gate"
                                        );
                                        let intent = Some((
                                            gate.clone(),
                                            result.outcome.delivery_id,
                                            artifact.display().to_string(),
                                        ));
                                        (receipt, intent)
                                    }
                                    Err(error) => {
                                        tracing::warn!(%error, "publish_file failed in delivery gate or staging");
                                        if error.kind()
                                            == std::io::ErrorKind::InvalidData
                                            && error.to_string()
                                                == "DELIVERY_ARTIFACT_CHANGED"
                                        {
                                            return publish_error(
                                                "DELIVERY_ARTIFACT_CHANGED",
                                                "chat.publish.not_verified",
                                                "This file changed after verification.",
                                            );
                                        }
                                        return publish_error(
                                            "PUBLISH_FAILED",
                                            "chat.publish.failed",
                                            "Couldn't publish the file.",
                                        );
                                    }
                                }
                            } else {
                                match store_clone.prepare(prepare_args) {
                                    Ok(receipt) => (receipt, None),
                                    Err(error) => {
                                        tracing::warn!(%error, "publish_file could not stage the file");
                                        return publish_error(
                                            "PUBLISH_FAILED",
                                            "chat.publish.failed",
                                            "Couldn't publish the file.",
                                        );
                                    }
                                }
                            };
                        if signal_clone.is_cancelled() {
                            // Close the staged intent before returning CANCELLED
                            // so a cancelled tool call never leaves a ghost
                            // in_doubt entry in the audit log.
                            if let Some((gate, delivery_id, artifact_path)) =
                                staged_intent
                            {
                                let _ = gate.abort_intent(
                                    &delivery_id,
                                    &artifact_path,
                                    &receipt.sha256,
                                    "publish_cancelled",
                                    now_ms(),
                                );
                            }
                            return publish_error(
                                "CANCELLED",
                                "chat.publish.cancelled",
                                "File publication was cancelled.",
                            );
                        }
                        if let (
                            Some(log),
                            Some((_, delivery_id, artifact_path)),
                        ) = (staged_log, staged_intent)
                        {
                            log.lock()
                                .unwrap_or_else(
                                    std::sync::PoisonError::into_inner,
                                )
                                .push((
                                    delivery_id,
                                    artifact_path,
                                    receipt.sha256.clone(),
                                ));
                        }
                        let summary = json!({
                            "status": "staged",
                            "message": "File staged. It will be delivered when the turn completes. If all requested files are staged, finish the turn without creating extra copies.",
                            "ui_key": "chat.publish.staged",
                            "artifact_id": receipt.artifact_id,
                            "file_name": receipt.display_name,
                            "bytes": receipt.size_bytes,
                            "sha256": receipt.sha256,
                        });
                        let content = serde_json::to_string_pretty(&summary)
                            .unwrap_or_else(|_| summary.to_string());
                        let mut result = ToolExecutionResult::success_text(
                            content, summary,
                        );
                        if let ToolExecutionResult::Success {
                            delivery, ..
                        } = &mut result
                        {
                            *delivery = Some(Box::new(receipt));
                        }
                        result
                    })
                    .await
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "publish_file blocking task failed");
                        publish_error(
                            "PUBLISH_FAILED",
                            "chat.publish.failed",
                            "Couldn't publish the file.",
                        )
                    })
                })
            },
        )
        .with_artifact_delivery()
        .with_source(ToolSource::Host),
    )
}

#[cfg(test)]
mod tests {
    use super::publish_error;
    use super::{DeliveryStore, definition};
    use flowy_agent_core::{
        CancelToken, ContentBlock, SessionOrigin, ToolCallArgs,
        ToolExecutionResult, ToolRunContext,
    };
    use serde_json::json;

    #[tokio::test]
    async fn a_pptx_without_a_report_is_refused_at_the_publish_entry() {
        let root = std::env::temp_dir()
            .join(format!("flowy-publish-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store =
            crate::artifact_store::ArtifactStore::open(root.join("store"))
                .unwrap();
        let gate = DeliveryStore::new(root.join("delivery"));
        let tool = definition(store.clone(), Some(gate));
        let submission_id = format!("submission-{:032x}", 1);
        let output_root = root.join("workspace/outputs").join(&submission_id);
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::write(output_root.join("deck.pptx"), b"PK deck").unwrap();
        let context = ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: Some("session-1".to_owned()),
            cwd: Some(root.display().to_string()),
            todos: None,
            submission_id: Some(submission_id),
            session_origin: SessionOrigin::Home,
            output_root: Some(output_root),
            artifact_delivery_available: true,
        };
        let args = ToolCallArgs {
            call_id: "call-1".to_owned(),
            name: "publish_file".to_owned(),
            arguments: json!({
                "path": "deck.pptx",
                "delivery_key": "deck",
            }),
        };
        let result = (tool.execute)(args, context).await;
        let ToolExecutionResult::Error { code, .. } = result else {
            panic!("an unverified deck must be refused, got {result:?}");
        };
        assert_eq!(code, "DELIVERY_NOT_VERIFIED");
        let events = std::fs::read_to_string(
            root.join("delivery/events.jsonl"),
        )
        .expect("ordinary publish_file refusal must write events.jsonl");
        assert!(events.contains("deliver_blocked"));
        assert!(events.contains("DELIVERY_NOT_VERIFIED"));
        assert_eq!(store.usage().unwrap().staging_bytes, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn non_exempt_unknown_extension_is_refused_and_audited_while_exempt_csv_passes()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-publish-alltypes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store =
            crate::artifact_store::ArtifactStore::open(root.join("store"))
                .unwrap();
        let gate = DeliveryStore::new(root.join("delivery"));
        let tool = definition(store.clone(), Some(gate));
        let submission_id = format!("submission-{:032x}", 2);
        let output_root = root.join("workspace/outputs").join(&submission_id);
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::write(output_root.join("bundle.zip"), b"PK\x03\x04archive")
            .unwrap();
        std::fs::write(output_root.join("sales.csv"), b"col\n1\n").unwrap();
        let make_ctx = || ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: Some("session-2".to_owned()),
            cwd: Some(root.display().to_string()),
            todos: None,
            submission_id: Some(submission_id.clone()),
            session_origin: SessionOrigin::Home,
            output_root: Some(output_root.clone()),
            artifact_delivery_available: true,
        };

        let refused = (tool.execute)(
            ToolCallArgs {
                call_id: "call-zip".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": "bundle.zip",
                    "delivery_key": "zip",
                }),
            },
            make_ctx(),
        )
        .await;
        let ToolExecutionResult::Error { code, .. } = refused else {
            panic!("unknown unverified extension must be refused: {refused:?}");
        };
        assert_eq!(code, "DELIVERY_NOT_VERIFIED");
        assert_eq!(store.usage().unwrap().staging_bytes, 0);

        let allowed = (tool.execute)(
            ToolCallArgs {
                call_id: "call-csv".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": "sales.csv",
                    "delivery_key": "csv",
                }),
            },
            make_ctx(),
        )
        .await;
        assert!(matches!(
            allowed,
            ToolExecutionResult::Success {
                delivery: Some(_),
                ..
            }
        ));
        let events =
            std::fs::read_to_string(root.join("delivery/events.jsonl"))
                .unwrap();
        assert!(events.contains("deliver_blocked"));
        assert!(events.contains("deliver_exempt"));
        assert!(events.contains(crate::delivery::EXEMPT_NO_VERIFIER_V0));
        assert!(events.contains("deliver_intent"));
        assert!(
            !events.contains("\"deliver\""),
            "staging alone must not record final deliver before Library commit"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn tampered_pptx_after_verification_is_refused_with_artifact_changed()
    {
        let root = std::env::temp_dir()
            .join(format!("flowy-publish-tampered-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store =
            crate::artifact_store::ArtifactStore::open(root.join("store"))
                .unwrap();
        let gate = DeliveryStore::new(root.join("delivery"));
        let submission_id = format!("submission-{:032x}", 3);
        let output_root = root.join("workspace/outputs").join(&submission_id);
        std::fs::create_dir_all(&output_root).unwrap();
        let deck = output_root.join("deck.pptx");
        std::fs::write(&deck, b"PK original").unwrap();
        gate.record_report(&deck, Vec::new(), 10).unwrap();
        std::fs::write(&deck, b"PK modified-after-report").unwrap();

        let tool = definition(store.clone(), Some(gate));
        let result = (tool.execute)(
            ToolCallArgs {
                call_id: "call-tampered".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": "deck.pptx",
                    "delivery_key": "deck",
                }),
            },
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("session-3".to_owned()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: Some(submission_id),
                session_origin: SessionOrigin::Home,
                output_root: Some(output_root),
                artifact_delivery_available: true,
            },
        )
        .await;
        let ToolExecutionResult::Error { code, .. } = result else {
            panic!("tampered deck must be refused: {result:?}");
        };
        assert_eq!(code, "DELIVERY_ARTIFACT_CHANGED");
        assert_eq!(store.usage().unwrap().staging_bytes, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn publish_failures_keep_model_copy_and_a_ui_localization_key() {
        let ToolExecutionResult::Error {
            message, content, ..
        } = publish_error(
            "CANCELLED",
            "chat.publish.cancelled",
            "File publication was cancelled.",
        )
        else {
            panic!("expected an error result");
        };
        assert_eq!(message, "File publication was cancelled.");
        let [ContentBlock::Text { text }] = content.as_slice() else {
            panic!("expected one text block");
        };
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["ui_key"], "chat.publish.cancelled");
        assert_eq!(value["message"], "File publication was cancelled.");
    }

    #[tokio::test]
    async fn publish_file_accepts_submission_prefixed_relative_paths() {
        let root = std::env::temp_dir()
            .join(format!("flowy-publish-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store =
            crate::artifact_store::ArtifactStore::open(root.join("store"))
                .unwrap();
        let gate = DeliveryStore::new(root.join("delivery"));
        let submission_id = format!("submission-{:032x}", 9);
        let output_root = root.join("workspace/outputs").join(&submission_id);
        std::fs::create_dir_all(&output_root).unwrap();
        std::fs::write(output_root.join("sales.csv"), b"col\n1\n").unwrap();

        let tool = definition(store, Some(gate));
        let result = (tool.execute)(
            ToolCallArgs {
                call_id: "call-prefixed".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": format!("outputs\\{submission_id}\\sales.csv"),
                    "delivery_key": "sales",
                }),
            },
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("session-prefix".to_owned()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: Some(submission_id),
                session_origin: SessionOrigin::Home,
                output_root: Some(output_root),
                artifact_delivery_available: true,
            },
        )
        .await;
        assert!(
            matches!(
                result,
                ToolExecutionResult::Success {
                    delivery: Some(_),
                    ..
                }
            ),
            "submission-prefixed relative path must publish cleanly: {result:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn stale_contract_revision_report_is_refused_at_publish_file() {
        let root = std::env::temp_dir()
            .join(format!("flowy-publish-stale-rev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store =
            crate::artifact_store::ArtifactStore::open(root.join("store"))
                .unwrap();
        let gate = DeliveryStore::new(root.join("delivery"));
        let submission_id = format!("submission-{:032x}", 10);
        let output_root = root.join("workspace/outputs").join(&submission_id);
        std::fs::create_dir_all(&output_root).unwrap();
        let deck = output_root.join("deck.pptx");
        std::fs::write(&deck, b"PK rev1-deck").unwrap();
        gate.record_report_bytes_with_revision(
            &deck,
            b"PK rev1-deck",
            Vec::new(),
            Some(1),
            10,
        )
        .unwrap();

        let tool = super::definition_with_revision(
            store.clone(),
            Some(gate),
            Some(2),
            None,
        );
        let result = (tool.execute)(
            ToolCallArgs {
                call_id: "call-stale-rev".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": "deck.pptx",
                    "delivery_key": "deck",
                }),
            },
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("session-rev".to_owned()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: Some(submission_id),
                session_origin: SessionOrigin::Home,
                output_root: Some(output_root),
                artifact_delivery_available: true,
            },
        )
        .await;
        let ToolExecutionResult::Error { code, .. } = result else {
            panic!(
                "stale rev=1 report must be refused under rev=2: {result:?}"
            );
        };
        assert_eq!(code, "DELIVERY_CONTRACT_REVISION_MISMATCH");
        assert_eq!(store.usage().unwrap().staging_bytes, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn normalize_publish_relative_path_accepts_in_scope_absolute_and_rejects_escape_or_junction()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-publish-abs-norm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let submission_id = format!("submission-{:032x}", 11);
        let other_sub = format!("submission-{:032x}", 12);
        let output_root =
            root.join("workspace").join("outputs").join(&submission_id);
        let sibling_root =
            root.join("workspace").join("outputs").join(&other_sub);
        std::fs::create_dir_all(output_root.join("nested")).unwrap();
        std::fs::create_dir_all(&sibling_root).unwrap();
        let report_file = output_root.join("report.pptx");
        let nested_csv = output_root.join("nested").join("sales.csv");
        let sibling_file = sibling_root.join("other.pptx");
        std::fs::write(&report_file, b"PK report").unwrap();
        std::fs::write(&nested_csv, b"col\n1\n").unwrap();
        std::fs::write(&sibling_file, b"PK sibling").unwrap();

        assert_eq!(
            super::normalize_publish_relative_path(
                &format!("outputs/{submission_id}/nested/sales.csv"),
                &output_root,
                &other_sub,
            ),
            Ok("nested/sales.csv".to_owned())
        );
        // (a) Positive: exact absolute path inside output_root passes.
        assert_eq!(
            super::normalize_publish_relative_path(
                &report_file.to_string_lossy(),
                &output_root,
                &submission_id,
            ),
            Ok("report.pptx".to_owned())
        );
        assert_eq!(
            super::normalize_publish_relative_path(
                &nested_csv.to_string_lossy(),
                &output_root,
                &submission_id,
            ),
            Ok("nested/sales.csv".to_owned())
        );

        #[cfg(windows)]
        {
            // Mixed-case + forward slashes + verbatim `\\?\` prefix inside output_root passes.
            let raw = report_file.to_string_lossy();
            let mixed_slash = raw.replace('\\', "/").to_ascii_uppercase();
            assert_eq!(
                super::normalize_publish_relative_path(
                    &mixed_slash,
                    &output_root,
                    &submission_id,
                )
                .map(|s| s.to_ascii_lowercase()),
                Ok("report.pptx".to_owned())
            );
            let verbatim = format!(r"\\?\{}", raw.replace('/', r"\"));
            assert_eq!(
                super::normalize_publish_relative_path(
                    &verbatim,
                    &output_root,
                    &submission_id,
                ),
                Ok("report.pptx".to_owned())
            );
        }

        // Full publish_file tool accepts in-scope absolute path for exempt CSV.
        let store =
            crate::artifact_store::ArtifactStore::open(root.join("store"))
                .unwrap();
        let gate = DeliveryStore::new(root.join("delivery"));
        let tool = definition(store, Some(gate));
        let ok_res = (tool.execute)(
            ToolCallArgs {
                call_id: "call-abs-csv".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": nested_csv.to_string_lossy().into_owned(),
                    "delivery_key": "sales-abs",
                }),
            },
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("session-abs".to_owned()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: Some(submission_id.clone()),
                session_origin: SessionOrigin::Home,
                output_root: Some(output_root.clone()),
                artifact_delivery_available: true,
            },
        )
        .await;
        assert!(
            matches!(
                ok_res,
                ToolExecutionResult::Success {
                    delivery: Some(_),
                    ..
                }
            ),
            "in-scope absolute path must publish cleanly: {ok_res:?}"
        );

        // (b) Hostile: `..` escape, sibling `outputs/sub-OTHER`, UNC/device, and directory itself fail with actionable hint.
        let escape_path =
            format!("{}/../outside.pptx", output_root.to_string_lossy());
        for bad in [
            escape_path.as_str(),
            &sibling_file.to_string_lossy(),
            &output_root.to_string_lossy(),
            r"\\server\share\report.pptx",
            r"\\?\UNC\server\share\report.pptx",
            r"\\.\COM1",
            "CON.pptx",
            "",
        ] {
            let err = super::normalize_publish_relative_path(
                bad,
                &output_root,
                &submission_id,
            )
            .expect_err(&format!("must reject {bad:?}"));
            assert!(
                err.contains("output directory"),
                "rejection for {bad:?} must be actionable, got: {err}"
            );
        }

        // Tool response returns actionable rejection while preserving code & ui_key.
        let sibling_res = (tool.execute)(
            ToolCallArgs {
                call_id: "call-sibling".to_owned(),
                name: "publish_file".to_owned(),
                arguments: json!({
                    "path": sibling_file.to_string_lossy().into_owned(),
                    "delivery_key": "sibling",
                }),
            },
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("session-abs".to_owned()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: Some(submission_id.clone()),
                session_origin: SessionOrigin::Home,
                output_root: Some(output_root.clone()),
                artifact_delivery_available: true,
            },
        )
        .await;
        let ToolExecutionResult::Error {
            code,
            message,
            content,
        } = sibling_res
        else {
            panic!("sibling submission path must fail closed: {sibling_res:?}");
        };
        assert_eq!(code, "PUBLISH_FAILED");
        assert!(message.contains("output directory"), "got: {message}");
        let [ContentBlock::Text { text }] = content.as_slice() else {
            panic!("expected text error payload");
        };
        let payload: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(payload["ui_key"], "chat.publish.failed");

        // (c) Hostile: Windows NTFS junction / Unix dir symlink inside output_root fails closed.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let outside_dir = root.join("outside-target");
            std::fs::create_dir_all(&outside_dir).unwrap();
            std::fs::write(outside_dir.join("secret.pptx"), b"PK secret")
                .unwrap();
            let junc = output_root.join("junc-link");
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&junc)
                .arg(&outside_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .expect("mklink /J");
            assert!(
                out.status.success(),
                "mklink /J must succeed: stdout={}, stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
            for via_junc in [
                "junc-link/secret.pptx".to_owned(),
                junc.join("secret.pptx").to_string_lossy().into_owned(),
            ] {
                let err = super::normalize_publish_relative_path(
                    &via_junc,
                    &output_root,
                    &submission_id,
                )
                .expect_err("junction inside output_root must be rejected");
                assert!(
                    err.contains("output directory"),
                    "junction error must be actionable: {err}"
                );
            }
            let _ = std::fs::remove_dir(&junc);
        }
        #[cfg(unix)]
        {
            let outside_dir = root.join("outside-target");
            std::fs::create_dir_all(&outside_dir).unwrap();
            std::fs::write(outside_dir.join("secret.pptx"), b"PK secret")
                .unwrap();
            let link = output_root.join("sym-link");
            std::os::unix::fs::symlink(&outside_dir, &link).unwrap();
            let err = super::normalize_publish_relative_path(
                &link.join("secret.pptx").to_string_lossy(),
                &output_root,
                &submission_id,
            )
            .expect_err("symlink inside output_root must be rejected");
            assert!(err.contains("output directory"));
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
