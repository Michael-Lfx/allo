//! Router pending-card routing and `ask_user_choice` `PreToolHook` suspension.

use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use flowy_agent_core::{
    DisambiguationOption, PendingCard, PreToolDecision, PreToolHook, TurnScope,
    tools::ToolDefinition,
    types::{ToolCallArgs, ToolExecutionResult, ToolRunContext},
};
use serde_json::{Value, json};

use super::RoutedPendingCard;
use super::dispatch_planner::{arg_opt_str, arg_str};
use super::ownership_guard::{
    find_object_owner_globally, resolve_candidate_workspace_root,
};
use crate::handle::{AgentRuntime, lock, next_stamp, now_ms};

fn next_choice_card_id(now: u64) -> String {
    format!("choice-{now}-{}", next_stamp())
}

/// Build the Router's dedicated [`PreToolHook`] intercepting `ask_user_choice`
/// and suspending the turn immediately (`PreToolDecision::SuspendWithCard`).
pub(in crate::handle) fn build_router_pre_tool_hook(
    harness: Weak<AgentRuntime>,
    router_id: String,
    caller_submission_id: Option<String>,
    origin_message_id: Option<String>,
    authoritative_turn_scope: Option<TurnScope>,
) -> PreToolHook {
    let bound_account = harness
        .upgrade()
        .map(|h| super::history::BoundAccountContext::capture(&h));
    Arc::new(move |_call_id: &str, tool_name: &str, args: &Value| {
        if matches!(tool_name, "search_history" | "read_history") {
            return super::history::evaluate_history_pre_tool_hook(
                &harness,
                &router_id,
                caller_submission_id.as_deref(),
                origin_message_id.as_deref(),
                authoritative_turn_scope.as_ref(),
                bound_account,
            );
        }
        if tool_name != "ask_user_choice" {
            return PreToolDecision::Allow;
        }
        let prompt = arg_str(args, "prompt");
        if prompt.is_empty() {
            return PreToolDecision::Deny {
                reason: "INVALID_ARGS: ask_user_choice requires a non-empty `prompt`".to_owned(),
            };
        }
        let impact_boundary = arg_opt_str(args, "impact_boundary")
            .unwrap_or_else(|| {
                "仅执行你确认的选项，未选对象保持原样".to_owned()
            });
        let allow_multi = args
            .get("allow_multi")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let Some(raw_options) = args.get("options").and_then(Value::as_array)
        else {
            return PreToolDecision::Deny {
                reason: "INVALID_ARGS: ask_user_choice requires a non-empty `options` array".to_owned(),
            };
        };
        if raw_options.is_empty() {
            return PreToolDecision::Deny {
                reason:
                    "INVALID_ARGS: ask_user_choice `options` must not be empty"
                        .to_owned(),
            };
        }
        let upgraded_harness = harness.upgrade();
        let engine = upgraded_harness
            .as_ref()
            .and_then(|h| lock(&h.engine).clone());
        let mut seen_ids = BTreeSet::new();
        let mut options = Vec::with_capacity(raw_options.len());
        for raw in raw_options {
            let object_id = arg_str(raw, "object_id");
            let label = arg_str(raw, "label");
            if object_id.is_empty() || label.is_empty() {
                return PreToolDecision::Deny {
                    reason: "INVALID_ARGS: each option requires non-empty `object_id` and `label`".to_owned(),
                };
            }
            if !seen_ids.insert(object_id.to_owned()) {
                return PreToolDecision::Deny {
                    reason: format!(
                        "INVALID_ARGS: duplicate option object_id `{object_id}`"
                    ),
                };
            }
            if let Some(eng) = &engine {
                if crate::handle::target_scope::is_candidate_id(object_id) {
                    let valid_cand = upgraded_harness
                        .as_ref()
                        .and_then(|h| {
                            let rec = eng.session(&router_id)?;
                            let cand =
                                rec.target_candidates.get(object_id)?;
                            let resolved_origin = origin_message_id
                                .clone()
                                .or_else(|| {
                                    caller_submission_id
                                        .as_deref()
                                        .and_then(|sub| {
                                            eng.origin_message_id_for_submission(
                                                &router_id, sub,
                                            )
                                        })
                                });
                            let effective_scope = h
                                .resolve_effective_dispatch_scope(
                                    &rec,
                                    caller_submission_id.as_deref(),
                                    resolved_origin.as_deref(),
                                    authoritative_turn_scope.as_ref(),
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
                                .map(|ws| ws.root.as_path())?;
                            let cand_root = resolve_candidate_workspace_root(
                                eng,
                                &h.state.root,
                                &rec,
                                object_id,
                                cand,
                            )?;
                            if !crate::handle::target_scope::workspace_roots_equal(
                                &cand_root,
                                authorized_root,
                            ) {
                                return None;
                            }
                            let safe_root =
                                crate::handle::validate_bound_workspace_dir(
                                    &cand_root,
                                )
                                .ok()?;
                            let current =
                                crate::handle::target_scope::verify_workspace_regular_file(
                                    &safe_root,
                                    &cand.rel_path,
                                    None,
                                )
                                .ok()?;
                            current
                                .sha256
                                .eq_ignore_ascii_case(&cand.sha256)
                                .then_some(cand.clone())
                        });
                    if valid_cand.is_none() {
                        return PreToolDecision::Deny {
                            reason: format!(
                                "INVALID_TARGET_CANDIDATE: candidate `{object_id}` is missing, changed, or outside the current workspace"
                            ),
                        };
                    }
                } else if let Some((_, owner_root)) =
                    find_object_owner_globally(eng, object_id)
                    && owner_root != router_id
                {
                    return PreToolDecision::Deny {
                        reason: format!(
                            "OBJECT_OWNERSHIP_DENIED: option `{object_id}` belongs to another conversation"
                        ),
                    };
                }
            }
            let anchor_summary = raw
                .get("anchor_summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let extension = raw
                .get("extension")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let verified_label = engine
                .as_ref()
                .filter(|_| {
                    crate::handle::target_scope::is_candidate_id(object_id)
                })
                .and_then(|eng| eng.session(&router_id))
                .and_then(|rec| {
                    rec.target_candidates
                        .get(object_id)
                        .map(|c| c.rel_path.clone())
                })
                .unwrap_or_else(|| label.to_owned());
            options.push(DisambiguationOption {
                object_id: object_id.to_owned(),
                label: verified_label,
                anchor_summary,
                extension,
            });
        }
        let now = now_ms();
        let card = PendingCard::Disambiguation {
            card_id: next_choice_card_id(now),
            created_at_ms: now,
            prompt: prompt.to_owned(),
            impact_boundary,
            options,
            allow_multi,
            dispatch_receipt_id: None,
            submission: None,
        };
        PreToolDecision::SuspendWithCard {
            card,
            reason: "USER_CHOICE_REQUIRED: awaiting explicit user selection"
                .to_owned(),
        }
    })
}

pub(super) fn ask_user_choice_tool() -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "ask_user_choice",
        "Pause and present a compact disambiguation/choice card before executing an ambiguous modification. Keep `prompt` to 1 short sentence, option `label` <= 12 words, omit `anchor_summary` unless disambiguating paths/files, and do not repeat the card options in prose.",
        json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "Short 1-sentence question shown on the card."
                },
                "impact_boundary": {
                    "type": "string",
                    "description": "Optional brief scope note (<= 30 words)."
                },
                "allow_multi": { "type": "boolean" },
                "options": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "object_id": { "type": "string" },
                            "label": {
                                "type": "string",
                                "description": "Concise option label (<= 12 words)."
                            },
                            "anchor_summary": {
                                "type": "string",
                                "description": "Optional short path or disambiguator only when needed."
                            },
                            "extension": { "type": "string" }
                        },
                        "required": ["object_id", "label"]
                    }
                }
            },
            "required": ["prompt", "options"]
        }),
        |_args: ToolCallArgs, _ctx: ToolRunContext| {
            Box::pin(async {
                ToolExecutionResult::error(
                    "HOST_HOOK_BYPASSED",
                    "ask_user_choice must be suspended by host pre_tool_hook",
                )
            })
        },
    ))
}

impl AgentRuntime {
    pub(in crate::handle) fn root_pending_cards(
        &self,
        root_session_id: &str,
    ) -> Vec<RoutedPendingCard> {
        let Some(engine) = lock(&self.engine).clone() else {
            return Vec::new();
        };
        let mut cards = Vec::new();
        if let Some(root) = engine.session(root_session_id) {
            for card in root.pending_cards {
                cards.push(RoutedPendingCard {
                    root_session_id: root_session_id.to_owned(),
                    owner_session_id: root.id.clone(),
                    owner_role: root.role,
                    card,
                });
            }
        }
        for child in engine.child_sessions(root_session_id) {
            for card in child.pending_cards {
                cards.push(RoutedPendingCard {
                    root_session_id: root_session_id.to_owned(),
                    owner_session_id: child.id.clone(),
                    owner_role: child.role,
                    card,
                });
            }
        }
        cards.sort_by_key(|item| item.card.created_at_ms());
        cards
    }
}
