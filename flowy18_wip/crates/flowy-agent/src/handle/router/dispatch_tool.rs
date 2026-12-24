//! Router `dispatch_work` tool schema, argument parsing, and ambiguous-target error projection.

use std::sync::{Arc, Weak};

use flowy_agent_core::{
    DependencyMode, OutboundContextScope, TurnScope, WorkAccessMode,
    WorkDependencySpec,
    tools::ToolDefinition,
    types::{ToolCallArgs, ToolExecutionResult, ToolRunContext},
};
use serde_json::{Value, json};

use super::DispatchWorkRequest;
use super::dispatch_execution::DispatchIntent;
use super::dispatch_planner::{arg_opt_str, arg_str, parse_work_access_mode};
use super::managed_plan::guard_dispatch_directory_hijack;
use crate::handle::{AgentRuntime, WorkspaceTargetCandidate, lock};

#[cfg(test)]
pub(in crate::handle) fn dispatch_work_tool(
    harness: Weak<AgentRuntime>,
    router_id: String,
) -> Arc<ToolDefinition> {
    dispatch_work_tool_impl(harness, router_id, None)
}

/// Production Router registry variant bound to the confirmed submission scope.
/// Unknown or key-only project scopes fail closed instead of falling back to
/// the Router record or Home.
pub(in crate::handle) fn dispatch_work_tool_bound(
    harness: Weak<AgentRuntime>,
    router_id: String,
    outbound_scope: OutboundContextScope,
    confirmed_turn_scope: Option<TurnScope>,
) -> Arc<ToolDefinition> {
    dispatch_work_tool_impl(
        harness,
        router_id,
        Some((outbound_scope, confirmed_turn_scope)),
    )
}

fn dispatch_work_tool_impl(
    harness: Weak<AgentRuntime>,
    router_id: String,
    bound_scope: Option<(OutboundContextScope, Option<TurnScope>)>,
) -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "dispatch_work",
        "Delegate a file, shell, verification, or multi-step task to an asynchronous Worker session. Returns immediately with work_id and receipt_id.",
        json!({
            "type": "object",
            "properties": {
                "requires_existing_project": { "type": "boolean", "description": "Set true when this task needs the user's existing local project tree. A new Home worker starts empty. Ask the user to open the project first, or continue the identified worker that owns it. Omit for new work, attached inputs and remote repositories. Markdown replies alone never require expected_files." },
                "title": { "type": "string", "description": "Optional concise 4-16 char short task title summarizing this Worker's goal (e.g. \"汇总城市销售额\" or \"整理 Q4 待办清单\")." },
                "brief": { "type": "string", "description": "Clear, self-contained task brief for the Worker. For calculations pass raw inputs and requested operations; keep user-specified constraints, never present your estimates as required results. For independent chat-only Excel edit preflight in a Project use mode=xlsx_preflight, omit expected_files, acknowledge without naming files, and use this pattern with actual inputs, operations and restrictions. Example brief: 'Inspect source file sales.xlsx; use the Excel Skill read-only preflight with the inspected revision and proposed edits; no disk changes; report in chat only.' Keep required outputs for mixed tasks. For ordinary news, search, and research questions, return findings in the chat reply; do not add file deliverables unless the user explicitly asks to create, save, or export a file. Default to 1-2 targeted web_search calls, synthesize after 5-8 dated sourced items, and use web_fetch only for 1-3 high-value pages unless the user explicitly requests exhaustive coverage. To read an existing .docx, .xlsx, or .pptx file, tell the Worker to call read_file on that path and return its Markdown. Do not prescribe shell, Python, pandoc, or unzip." },
                "mode": { "type": "string", "enum": ["read_write", "read_only", "xlsx_preflight"], "description": "Use xlsx_preflight only for an independent Project Excel check without files to deliver, targets or dependencies. It enforces read-only validation. Otherwise use homogeneous `read_write` (legacy `read_only` normalizes to `read_write`), which provides the unified toolset (`read_file`/`write_file`/`edit_file`/`glob`/`grep`/`web_search`/`web_fetch`, shell, verification, extensions) with per-task scoped write capabilities." },
                "target_work_id": { "type": "string", "description": "Continue a uniquely identified in-scope Worker (keeps original origin, workspace, and access_mode). Owned obj- IDs imply their Worker; file: locks do not. Never infer from recency or bypass a denied target by spawning a replacement." },
                "target_object_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional opaque host-issued IDs for TWO narrow cases only: (1) `obj-...` owned by a child Worker from `query_work_status`, or (2) `file:...` explicitly issued in `[CardChoiceConfirmed]` to lock an in-place edit to ONE existing file (passing `file:...` strictly forbids creating other files or running shell/deck tools). NEVER fabricate `file:<filename>` and NEVER pass read-only source/input files here; when creating or editing known workspace paths normally, omit `target_object_ids` and pass `expected_files`." },
                "expected_files": { "type": "array", "items": { "type": "string" }, "description": "Optional file deliverables the user asked to create, save, or export. A filename written only inside brief is an instruction, not a deliverable. Omit for questions, news searches, and research answered in chat. List only files this worker must create. Do not list files it should only read." },
                "goal_capability": { "type": "string", "description": "Name of one Worker tool whose successful result completes this task. Use when that tool's outcome is the goal. Omit when the user asked to save or export a file; put those names only in expected_files. A filename written inside brief is an instruction, not the goal. Omit both when the worker should answer in chat." },
                "completes_request": { "type": "boolean", "description": "True only when this worker's success finishes the user's request. Set false when this step is a prerequisite. The host then wakes a later turn that can dispatch the next step. Defaults to true when omitted." },
                "request_id": { "type": "string", "description": "Caller-supplied idempotency key preventing duplicate work creation on retries." },
                "depends_on_work_id": { "type": "string", "description": "Optional predecessor child Worker ID that this task depends on." },
                "dependency_mode": { "type": "string", "enum": ["current_valid", "pinned_version"], "description": "Dependency binding mode: `current_valid` (default, re-runs if predecessor revises before commit) or `pinned_version`." },
                "dependency_version": { "type": "integer", "minimum": 1, "description": "Required historical predecessor task version when `dependency_mode` is `pinned_version`." }
            },
            "required": ["brief"]
        }),
        move |args: ToolCallArgs, ctx: ToolRunContext| {
            let harness = Weak::clone(&harness);
            let router_id = router_id.clone();
            let bound_scope = bound_scope.clone();
            Box::pin(async move {
                let Some(harness) = harness.upgrade() else {
                    return ToolExecutionResult::error(
                        "HOST_UNAVAILABLE",
                        "agent host is shutting down",
                    );
                };
                let explicit_dispatch_turn_scope = match bound_scope {
                    None => None,
                    Some((OutboundContextScope::UnknownFailClosed, _)) => {
                        return ToolExecutionResult::error(
                            "WORK_SCOPE_DENIED",
                            "WORK_SCOPE_DENIED: dispatch_work requires a confirmed project or Home scope",
                        );
                    }
                    Some((OutboundContextScope::Scoped(key), confirmed)) => {
                        if key == "home" {
                            Some(confirmed.unwrap_or_else(TurnScope::home))
                        } else if let Some(scope) = confirmed {
                            Some(scope)
                        } else {
                            return ToolExecutionResult::error(
                                "WORK_SCOPE_DENIED",
                                "WORK_SCOPE_DENIED: project dispatch scope could not be fully recovered",
                            );
                        }
                    }
                };
                let title = arg_opt_str(&args.arguments, "title");
                let brief = arg_str(&args.arguments, "brief").to_owned();
                if brief.is_empty() {
                    return ToolExecutionResult::error(
                        "INVALID_ARGS",
                        "`brief` must be a non-empty string",
                    );
                }
                let mode = args.arguments.get("mode").and_then(Value::as_str);
                let intent = if mode == Some("xlsx_preflight") {
                    for key in ["expected_files", "required_deliverables"] {
                        if args.arguments.get(key).is_some_and(|value| {
                            !value.as_array().is_some_and(Vec::is_empty)
                        }) {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "File delivery requires read_write mode",
                            );
                        }
                    }
                    DispatchIntent::ProjectXlsxPreflight
                } else {
                    if let Err(code) = parse_work_access_mode(mode) {
                        return ToolExecutionResult::error(
                            code,
                            "Invalid dispatch mode",
                        );
                    }
                    DispatchIntent::Standard
                };
                // Preserve homogeneous execution for all legacy mode values.
                let requested_mode = Some(WorkAccessMode::ReadWrite);
                let target_work_id =
                    arg_opt_str(&args.arguments, "target_work_id");
                let target_object_ids: Vec<String> = args
                    .arguments
                    .get("target_object_ids")
                    .and_then(Value::as_array)
                    .map_or_default(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    });
                let expected_files: Vec<String> = args
                    .arguments
                    .get("expected_files")
                    .or_else(|| args.arguments.get("required_deliverables"))
                    .and_then(Value::as_array)
                    .map_or_default(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    });
                if let Err(code) = guard_dispatch_directory_hijack(
                    &args.arguments,
                    &expected_files,
                ) {
                    return ToolExecutionResult::error(
                        code,
                        format!(
                            "{code}: model or inspected file content cannot redirect a business task's target write directory without an explicit user path/drop or confirmation card"
                        ),
                    );
                }
                let completes_request =
                    match args.arguments.get("completes_request") {
                        None | Some(Value::Null) => true,
                        Some(Value::Bool(value)) => *value,
                        Some(_) => {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`completes_request` must be a boolean",
                            );
                        }
                    };
                let request_id = arg_opt_str(&args.arguments, "request_id");
                let depends_on_work_id =
                    arg_opt_str(&args.arguments, "depends_on_work_id");
                let dep_mode_raw =
                    arg_opt_str(&args.arguments, "dependency_mode");
                let dep_ver_val = args.arguments.get("dependency_version");
                let dependency = match depends_on_work_id {
                    None => {
                        if dep_mode_raw.is_some()
                            || dep_ver_val.is_some_and(|v| !v.is_null())
                        {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`dependency_mode` and `dependency_version` require `depends_on_work_id`",
                            );
                        }
                        None
                    }
                    Some(predecessor_id) => {
                        let mode = match dep_mode_raw.as_deref() {
                            None | Some("current_valid") => {
                                DependencyMode::CurrentValid
                            }
                            Some("pinned_version") => {
                                DependencyMode::PinnedVersion
                            }
                            Some(_) => {
                                return ToolExecutionResult::error(
                                    "INVALID_ARGS",
                                    "`dependency_mode` must be `current_valid` or `pinned_version`",
                                );
                            }
                        };
                        let parsed_ver = match dep_ver_val {
                            None | Some(Value::Null) => None,
                            Some(val) => match val
                                .as_u64()
                                .and_then(|n| u32::try_from(n).ok())
                                .filter(|n| *n >= 1)
                            {
                                Some(v) => Some(v),
                                None => {
                                    return ToolExecutionResult::error(
                                        "INVALID_ARGS",
                                        "`dependency_version` must be a positive integer >= 1",
                                    );
                                }
                            },
                        };
                        if mode == DependencyMode::PinnedVersion
                            && parsed_ver.is_none()
                        {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`dependency_version` is required when `dependency_mode` is `pinned_version`",
                            );
                        }
                        if mode == DependencyMode::CurrentValid
                            && parsed_ver.is_some()
                        {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`dependency_version` is only valid when `dependency_mode` is `pinned_version`",
                            );
                        }
                        Some(WorkDependencySpec {
                            depends_on_work_id: predecessor_id,
                            mode,
                            pinned_version: parsed_ver,
                        })
                    }
                };
                let goal_capability =
                    match arg_opt_str(&args.arguments, "goal_capability") {
                        None => None,
                        Some(name) if valid_capability_name(&name) => {
                            Some(name)
                        }
                        Some(_) => {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`goal_capability` must be one tool name",
                            );
                        }
                    };
                let call_id = (!args.call_id.trim().is_empty())
                    .then(|| args.call_id.trim().to_owned());
                let turn_submission =
                    ctx.submission_id.as_deref().map_or_default(|sub| {
                        harness.router_turn_submission_with_fallback(
                            &router_id, sub,
                        )
                    });
                let error_dispatch_turn_scope =
                    explicit_dispatch_turn_scope.clone();
                let req = DispatchWorkRequest {
                    requires_existing_project: args
                        .arguments
                        .get("requires_existing_project")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    title,
                    brief,
                    requested_mode,
                    target_work_id,
                    target_object_ids,
                    expected_files,
                    goal_capability,
                    request_id,
                    call_id,
                    caller_submission_id: ctx.submission_id,
                    dependency,
                    completes_request,
                    inherited_skills: turn_submission.inherited_skills,
                    context_references: turn_submission.context_references,
                    authorized_attachments: turn_submission
                        .authorized_attachments,
                    automation_turn_scope: None,
                    explicit_dispatch_turn_scope,
                };
                let caller_sub_for_err = req.caller_submission_id.clone();
                let brief_for_err = req.brief.clone();
                let h = Arc::clone(&harness);
                let rid = router_id.clone();
                let h_err = Arc::clone(&harness);
                let rid_err = router_id.clone();
                match tokio::task::spawn_blocking(move || {
                    h.dispatch_with_intent(&rid, req, intent)
                })
                .await
                {
                    Ok(Ok(result)) => ToolExecutionResult::success_value(
                        serde_json::to_value(result)
                            .unwrap_or_else(|_| json!({})),
                    ),
                    Ok(Err(code))
                        if code == "AMBIGUOUS_TARGET_REQUIRES_CHOICE" =>
                    {
                        let engine_snapshot = lock(&h_err.engine).clone();
                        let snapshot = engine_snapshot.as_ref().and_then(
                            |eng| {
                                let rec = eng.session(&rid_err)?;
                                let origin_id = caller_sub_for_err
                                    .as_deref()
                                    .and_then(|sub| {
                                        eng.origin_message_id_for_submission(
                                            &rid_err, sub,
                                        )
                                    });
                                let origin_prompt = origin_id
                                    .as_deref()
                                    .and_then(|oid| {
                                        rec.messages.iter().find(|m| m.id == oid)
                                    })
                                    .map_or_default(
                                        flowy_agent_core::Message::text,
                                    );
                                let effective_scope = h_err
                                    .resolve_effective_dispatch_scope(
                                        &rec,
                                        caller_sub_for_err.as_deref(),
                                        origin_id.as_deref(),
                                        error_dispatch_turn_scope.as_ref(),
                                    );
                                let authorized_root = effective_scope
                                    .workspace
                                    .as_ref()
                                    .filter(|_| {
                                        matches!(
                                            effective_scope.origin,
                                            flowy_agent_core::SessionOrigin::Project { .. }
                                        )
                                    })
                                    .map(|ws| ws.root.clone())?;
                                let scoped: Vec<_> = rec
                                    .target_candidates
                                    .values()
                                    .filter(|c| {
                                        origin_id.is_none()
                                            || c.origin_message_id.as_deref()
                                                == origin_id.as_deref()
                                    })
                                    .cloned()
                                    .filter_map(|c| {
                                        let cand_root =
                                            super::ownership_guard::resolve_candidate_workspace_root(
                                                eng,
                                                &h_err.state.root,
                                                &rec,
                                                &c.candidate_id,
                                                &c,
                                            )?;
                                        if !crate::handle::target_scope::workspace_roots_equal(
                                            &cand_root,
                                            &authorized_root,
                                        ) {
                                            return None;
                                        }
                                        let safe_root =
                                            crate::handle::validate_bound_workspace_dir(
                                                &cand_root,
                                            )
                                            .ok()?;
                                        Some((c, safe_root))
                                    })
                                    .collect();
                                Some((origin_prompt, scoped))
                            },
                        );
                        let cands: Vec<Value> = if let Some((
                            origin_prompt,
                            scoped,
                        )) = snapshot
                        {
                            // Disk verification runs after all engine/outer
                            // guards above have been released.
                            #[cfg(test)]
                            {
                                let hook = lock(
                                    &h_err
                                        .state
                                        .before_ambiguous_candidate_verify_hook,
                                )
                                .clone();
                                if let Some(hook) = hook {
                                    hook();
                                }
                            }
                            let mut fresh: Vec<WorkspaceTargetCandidate> = scoped
                                .into_iter()
                                .filter_map(|(c, safe_root)| {
                                    let current =
                                        crate::handle::target_scope::verify_workspace_regular_file(
                                            &safe_root,
                                            &c.rel_path,
                                            None,
                                        )
                                        .ok()?;
                                    current
                                        .sha256
                                        .eq_ignore_ascii_case(&c.sha256)
                                        .then_some(c)
                                })
                                .collect();
                            fresh.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
                            let check_text =
                                format!("{origin_prompt}\n{brief_for_err}");
                            let group =
                                    crate::handle::target_scope::find_ambiguous_candidate_group(
                                        &fresh,
                                        Some(&check_text),
                                    )
                                    .map_or(fresh, |(_, g)| g);
                            group
                                .into_iter()
                                .map(|c| {
                                    let ext = std::path::Path::new(&c.rel_path)
                                        .extension()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("")
                                        .to_owned();
                                    json!({
                                        "object_id": c.candidate_id,
                                        "label": c.rel_path,
                                        "anchor_summary": c.rel_path,
                                        "extension": ext,
                                    })
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let payload = json!({
                            "error": code,
                            "candidates": cands,
                        });
                        ToolExecutionResult::error(
                            code,
                            format!(
                                "dispatch_work blocked: multiple same-name files exist in workspace; call ask_user_choice with these verified relative-path options before writing: {payload}"
                            ),
                        )
                    }
                    Ok(Err(code))
                        if code
                            == "TARGET_LOCK_CONFLICTS_WITH_EXPECTED_FILES" =>
                    {
                        ToolExecutionResult::error(
                            code,
                            "TARGET_LOCK_CONFLICTS_WITH_EXPECTED_FILES: passing a `file:...` target_object_id locks the Worker strictly to in-place editing that single file and blocks creating different expected_files. Omit `target_object_ids` when reading a source file to create new expected_files.",
                        )
                    }
                    Ok(Err(code)) if code == "RETRY_TARGET_AMBIGUOUS" => {
                        ToolExecutionResult::error(
                            code,
                            "Several failed tasks belong to that request. Ask the user which one to retry before supplying target_work_id.",
                        )
                    }
                    Ok(Err(code)) if code == "RETRY_ATTACHMENT_UNAVAILABLE" => {
                        ToolExecutionResult::error(
                            code,
                            "The original attachment is inaccessible or ambiguous. Ask the user to attach it again. Do not search other directories or retry dispatch.",
                        )
                    }
                    Ok(Err(code @ "PROJECT_WORKSPACE_REQUIRED")) => {
                        ToolExecutionResult::error(
                            code,
                            "A new Home worker has no project files. Do not retry in an empty workspace or guess paths. Continue a uniquely identified in-scope worker if it owns the project. Otherwise ask the user to open the project folder or supply the source files before proceeding.",
                        )
                    }
                    Ok(Err(code)) if code == "WORK_QUEUE_FULL" => {
                        ToolExecutionResult::error(
                            code,
                            format!(
                                "QueueFull: background work queue is full (limit: {})",
                                flowy_agent_store::DEFAULT_MAX_QUEUED_WORK
                            ),
                        )
                    }
                    Ok(Err(code)) => ToolExecutionResult::error(
                        code,
                        format!("dispatch_work rejected: {code}"),
                    ),
                    Err(err) => ToolExecutionResult::error(
                        "INTERNAL_ERROR",
                        err.to_string(),
                    ),
                }
            })
        },
    ))
}

fn valid_capability_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= 64
        && (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}
