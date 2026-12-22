//! Submission IDs, prompt preflight routing, legacy handoff session creation,
//! deferred/live router dispatch, and composer transaction settlement.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use flowy_agent::{
    AgentHandle, AgentWorkspace, ContextReference, PromptSubmission,
    SessionOrigin, SessionRole,
};
use gpui::{BackgroundExecutor, Entity, Task};

use crate::composer::{
    ActiveRevisionTarget, ComposerSurfaceMode, ComposerView,
    SubmitCommitDisposition,
};
use crate::quote::ActiveQuote;
use crate::workspace_availability::WorkspaceAvailabilityCache;

pub(super) fn new_submission_id() -> u128 {
    static NEXT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    (timestamp << 32) | u128::from(std::process::id() ^ (sequence as u32))
}

pub(super) fn bind_draft_workspace(
    draft_workspace: &mut Option<PathBuf>,
    agent: &AgentHandle,
    root: Option<PathBuf>,
) {
    if let Some(root) = root {
        *draft_workspace = Some(root.clone());
        agent.set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(
            root,
        )));
        agent.set_origin_for_new_sessions(SessionOrigin::Project {
            project_id: None,
        });
    } else {
        *draft_workspace = None;
        agent.set_workspace_for_new_sessions(None);
        agent.set_origin_for_new_sessions(SessionOrigin::Home);
    }
}

pub(super) struct LegacyHandoffError {
    pub key: &'static str,
    pub emit_notice: bool,
}

pub(super) enum LegacyHandoffOutcome {
    AlreadyRouter(String),
    Created {
        legacy_id: String,
        new_router_id: String,
    },
}

pub(super) fn create_legacy_handoff_session(
    agent: &AgentHandle,
    workspace_availability: &mut WorkspaceAvailabilityCache,
) -> Result<LegacyHandoffOutcome, LegacyHandoffError> {
    if agent.is_initializing() {
        return Err(LegacyHandoffError {
            key: "library.loading",
            emit_notice: true,
        });
    }
    let Some(legacy_id) = agent.active_session_id() else {
        return Err(LegacyHandoffError {
            key: "notice.agent_failed",
            emit_notice: false,
        });
    };
    match agent.session_role(&legacy_id) {
        SessionRole::Router => {
            return Ok(LegacyHandoffOutcome::AlreadyRouter(legacy_id));
        }
        SessionRole::Standard => {}
        SessionRole::Worker => {
            return Err(LegacyHandoffError {
                key: "notice.agent_failed",
                emit_notice: false,
            });
        }
    }
    let bound_root = agent.session_bound_workspace(&legacy_id);
    if bound_root.is_none()
        && matches!(
            agent.session_origin(&legacy_id),
            Some(SessionOrigin::Project { .. })
        )
    {
        return Err(LegacyHandoffError {
            key: "project.folder_unavailable",
            emit_notice: true,
        });
    }
    let active_ws = agent.active_workspace();
    let created = if let Some(root) = bound_root {
        let available = crate::workspaces::root_available(&root);
        workspace_availability.set_active_status(&root, available);
        if !available {
            return Err(LegacyHandoffError {
                key: "project.folder_unavailable",
                emit_notice: true,
            });
        }
        let workspace = AgentWorkspace {
            project_id: active_ws.map_or_default(|ws| ws.project_id),
            root,
        };
        agent.create_router_project_session(workspace)
    } else {
        agent.create_router_session()
    };

    match created {
        Ok(new_router_id) => Ok(LegacyHandoffOutcome::Created {
            legacy_id,
            new_router_id,
        }),
        Err(key) => Err(LegacyHandoffError {
            key,
            emit_notice: true,
        }),
    }
}

pub(super) fn sync_composer_for_handoff(
    composer: &Entity<ComposerView>,
    new_router_id: &str,
    cx: &mut gpui::App,
) {
    composer.update(cx, |composer, _| {
        composer.clear_transient_state();
        composer.sync_draft_context(
            ComposerSurfaceMode::ActiveChat,
            Some(new_router_id),
        );
    });
}

pub(super) enum PromptSubmissionPlan {
    GoalProgress,
    Reject(&'static str),
    ReviseWork {
        target: ActiveRevisionTarget,
        rev_brief: String,
    },
    Defer {
        active_session: Option<String>,
        submission: PromptSubmission,
        allow_cold_start_draft: bool,
    },
    DispatchRouter {
        active_session: Option<String>,
        submission: PromptSubmission,
        direct_user_raw_digest: Option<[u8; 32]>,
    },
}

fn mentioned_opus(
    submission: &PromptSubmission,
) -> Result<Option<String>, &'static str> {
    let mut found = None;
    for reference in &submission.references {
        let ContextReference::Opus { opus_id, .. } = reference else {
            continue;
        };
        match &found {
            None => found = Some(opus_id.clone()),
            Some(current) if current == opus_id => {}
            Some(_) => return Err("creation.session_has_opus"),
        }
    }
    Ok(found)
}

pub(super) fn plan_prompt_submission(
    agent: &AgentHandle,
    composer: &Entity<ComposerView>,
    knowledge_catalog: &[crate::composer::KnowledgeMentionSeed],
    cloud_state: (Option<String>, bool, bool),
    draft_ctx: (
        Option<&flowy_ui::InputContent>,
        Option<&ActiveQuote>,
        Option<ActiveRevisionTarget>,
    ),
    cx: &gpui::App,
) -> PromptSubmissionPlan {
    let (model_id, cloud_ready, catalog_loading) = cloud_state;
    let (pending_override, submitted_quote, revision_target) = draft_ctx;
    if agent.is_initializing() {
        return PromptSubmissionPlan::Reject("library.loading");
    }
    if composer.read(cx).has_invalid_attachments() {
        return PromptSubmissionPlan::Reject(
            "composer.attachment_invalid_notice",
        );
    }
    let raw_plain_text = if revision_target.is_none() {
        composer.read(cx).read_raw_plain_text(
            pending_override,
            submitted_quote,
            cx,
        )
    } else {
        None
    };
    let submission = composer.read(cx).compile_submission(
        pending_override,
        submitted_quote,
        cx,
    );
    if !crate::composer::find_missing_knowledge_references(
        &submission,
        knowledge_catalog,
    )
    .is_empty()
    {
        return PromptSubmissionPlan::Reject("notice.knowledge_not_found");
    }
    let text = if submission.text.trim().is_empty() {
        submission.display_text.clone().unwrap_or_default()
    } else {
        submission.text.clone()
    };
    tracing::debug!(
        target: "flowy.prompt",
        stage = "StudioPanel::send_prompt",
        cloud_ready,
        model = ?model_id,
        chars = text.chars().count(),
        skills = submission.skills.len(),
        refs = submission.references.len(),
        "enter"
    );
    if submission.is_empty() {
        tracing::debug!(
            target: "flowy.prompt",
            stage = "StudioPanel::send_prompt",
            reason = "empty",
            "reject"
        );
        return PromptSubmissionPlan::Reject("notice.prompt_empty");
    }
    // Never infer read-only intent from free text, even when the eventual
    // model turn would only call query_work_status. Raw input also excludes
    // revisions, quotes, attachment trays and rich tokens.
    if raw_plain_text.as_deref() == Some("/progress")
        && submission.text == "/progress"
        && flowy_agent::is_plain_text_submission(&submission)
        && composer.read(cx).memory_preview_entries().is_empty()
    {
        return PromptSubmissionPlan::GoalProgress;
    }
    let active_session = if revision_target.is_some() {
        agent.active_session_id()
    } else {
        match mentioned_opus(&submission) {
            Ok(None) => agent.active_session_id(),
            Ok(Some(opus_id)) => match agent.prepare_mentioned_opus(&opus_id) {
                Ok(session_id) => Some(session_id),
                Err(key) => return PromptSubmissionPlan::Reject(key),
            },
            Err(key) => return PromptSubmissionPlan::Reject(key),
        }
    };
    let active_role =
        active_session.as_deref().map(|sid| agent.session_role(sid));
    // The live `Standard` dual-send path is retired: legacy conversations keep
    // full history viewing, pending-card resolution, and in-flight stop
    // controls, while new prompts hand off explicitly via
    // `continue_legacy_in_new_chat` ("Continue in new chat").
    if active_role == Some(SessionRole::Standard) {
        tracing::debug!(
            target: "flowy.prompt",
            stage = "StudioPanel::send_prompt",
            reason = "legacy_standard_retired",
            "reject"
        );
        return PromptSubmissionPlan::Reject(
            "chat.legacy_session_handoff_hint",
        );
    }
    if let Some(sid) = active_session.as_deref()
        && let Some(notice) = agent.session_route_status(sid).rejection_notice()
    {
        return PromptSubmissionPlan::Reject(notice);
    }
    if let Some(target) = revision_target {
        if !submission.attachments.is_empty() {
            return PromptSubmissionPlan::Reject(
                "notice.work_revision_attachments_unsupported",
            );
        }
        // Preserve pre-PR-7 whitespace folding for work revision briefs so
        // double-space revision drafts keep the existing UI-0b contract
        // (revisions are never attested for DM-22 direct-user provenance).
        let rev_brief = crate::composer::normalize_post_token_body(&text);
        if rev_brief.is_empty() {
            return PromptSubmissionPlan::Reject("notice.prompt_empty");
        }
        return PromptSubmissionPlan::ReviseWork { target, rev_brief };
    }
    let waiting_for_cloud = catalog_loading
        || ((!cloud_ready || model_id.is_none())
            && agent.requires_cloud_ready());
    // When NOT in active cold-start catalog loading, a brand-new draft MUST
    // have a verified service route (never silently deferring offline).
    if active_session.is_none()
        && !catalog_loading
        && !agent.can_send_new_session_route()
    {
        return PromptSubmissionPlan::Reject(
            "notice.route_identity_unverified",
        );
    }
    // Fresh drafts defer whenever awaiting cloud startup; existing Router
    // sessions defer only during cold-start catalog load (warm busy Routers
    // continue through `pending_router_followups`).
    if waiting_for_cloud && (active_session.is_none() || catalog_loading) {
        return PromptSubmissionPlan::Defer {
            allow_cold_start_draft: active_session.is_none() && catalog_loading,
            active_session,
            submission,
        };
    }
    if (!cloud_ready || model_id.is_none()) && agent.requires_cloud_ready() {
        tracing::debug!(
            target: "flowy.prompt",
            stage = "StudioPanel::send_prompt",
            reason = "cloud_or_model",
            "reject"
        );
        return PromptSubmissionPlan::Reject("notice.agent_failed");
    }
    if active_session.is_none() && !agent.can_send_new_session_route() {
        return PromptSubmissionPlan::Reject(
            "notice.route_identity_unverified",
        );
    }
    let direct_user_raw_digest = raw_plain_text
        .filter(|raw| {
            raw.as_str() == submission.text.as_str()
                && flowy_agent::is_plain_text_submission(&submission)
        })
        .map(|raw| flowy_agent::sha256_bytes(raw.as_bytes()));
    PromptSubmissionPlan::DispatchRouter {
        active_session,
        submission,
        direct_user_raw_digest,
    }
}

pub(super) fn spawn_work_revision_job(
    agent: AgentHandle,
    target: ActiveRevisionTarget,
    rev_brief: String,
    req_id: String,
    executor: &BackgroundExecutor,
) -> Task<Result<flowy_agent::DispatchWorkResult, &'static str>> {
    executor.spawn(async move {
        agent.revise_work(
            &target.root_session_id,
            &target.work_id,
            &rev_brief,
            &req_id,
        )
    })
}

pub(super) fn commit_deferred_prompt(
    agent: &AgentHandle,
    composer: &Entity<ComposerView>,
    target: (Option<&str>, Option<AgentWorkspace>, PromptSubmission, bool),
    draft_overrides: (Option<&flowy_ui::InputContent>, Option<ActiveQuote>),
    draft_quotes: &mut HashMap<String, ActiveQuote>,
    cx: &mut gpui::App,
) -> Result<(), &'static str> {
    let (active_session, draft_workspace, submission, allow_cold_start_draft) =
        target;
    let (pending_override, submitted_quote) = draft_overrides;
    if draft_workspace.as_ref().is_some_and(|workspace| {
        !crate::workspaces::root_available(&workspace.root)
    }) {
        return Err("project.folder_unavailable");
    }
    let draft_origin = match &draft_workspace {
        Some(ws) => SessionOrigin::Project {
            project_id: (!ws.project_id.trim().is_empty())
                .then(|| ws.project_id.clone()),
        },
        None => SessionOrigin::Home,
    };
    let receipt = if let Some(router_id) = active_session {
        agent.accept_deferred_router_submission_with_scope(
            router_id,
            submission,
            draft_origin,
            draft_workspace,
        )?
    } else if allow_cold_start_draft {
        agent.accept_cold_start_draft_submission(
            submission,
            draft_origin,
            draft_workspace,
            SessionRole::Router,
        )?
    } else {
        agent.accept_deferred_draft_submission(
            submission,
            draft_origin,
            draft_workspace,
            SessionRole::Router,
        )?
    };
    tracing::debug!(
        target: "flowy.prompt",
        stage = "StudioPanel::send_prompt",
        receipt = %receipt.id,
        "accepted-deferred"
    );
    composer.update(cx, |composer, cx| {
        composer.commit_deferred_submission(
            pending_override,
            submitted_quote,
            cx,
        );
    });
    if let Some(sid) = active_session {
        draft_quotes.remove(sid);
    }
    Ok(())
}

pub(super) struct LaunchedRouterDispatch {
    pub id: u128,
    pub generation: u64,
    pub stop: Arc<AtomicBool>,
    pub job: Task<(Result<String, &'static str>, bool)>,
}

impl LaunchedRouterDispatch {
    pub(super) async fn await_with_stop_guard(
        self,
        agent: AgentHandle,
        executor: &BackgroundExecutor,
    ) -> (u128, u64, Result<String, &'static str>) {
        let (result, stopped) = self.job.await;
        // A Stop click can arrive after the worker returns its receipt but
        // before this UI continuation runs. Keep it bound to that receipt.
        if !stopped
            && self.stop.load(Ordering::Acquire)
            && let Ok(session_id) = &result
        {
            let session_id = session_id.clone();
            executor
                .spawn(async move {
                    let _ = agent.stop_router_reply(&session_id);
                })
                .detach();
        }
        (self.id, self.generation, result)
    }
}

pub(super) type RouterDispatchPayload<'a> = (
    PromptSubmission,
    Option<[u8; 32]>,
    Option<String>,
    Option<AgentWorkspace>,
    Option<&'a flowy_ui::InputContent>,
    Option<ActiveQuote>,
);

pub(super) fn launch_router_dispatch(
    slots: (
        &mut Option<u128>,
        &mut u64,
        &mut bool,
        &mut Option<Arc<AtomicBool>>,
    ),
    composer: &Entity<ComposerView>,
    agent: &AgentHandle,
    payload: RouterDispatchPayload<'_>,
    executor: &BackgroundExecutor,
    cx: &mut gpui::App,
) -> LaunchedRouterDispatch {
    let (submission_slot, gen_slot, pending_slot, stop_slot) = slots;
    let (
        submission,
        direct_user_raw_digest,
        expected_active,
        expected_workspace,
        pending_override,
        submitted_quote,
    ) = payload;
    let id = *submission_slot.get_or_insert_with(new_submission_id);
    *gen_slot = gen_slot.wrapping_add(1);
    let generation = *gen_slot;
    *pending_slot = true;
    let stop = Arc::new(AtomicBool::new(false));
    *stop_slot = Some(Arc::clone(&stop));
    composer.update(cx, |composer, cx| {
        composer.begin_submit_transaction(
            pending_override,
            submitted_quote,
            cx,
        );
    });

    let expected_generation = agent.context_generation();
    let worker_agent = agent.clone();
    let worker_stop = Arc::clone(&stop);
    let job = executor.spawn(async move {
        let result = if worker_stop.load(Ordering::Acquire) {
            Err("notice.agent_busy")
        } else if expected_workspace.as_ref().is_some_and(|workspace| {
            !crate::workspaces::root_available(&workspace.root)
        }) {
            Err("project.folder_unavailable")
        } else {
            worker_agent.submit_primary_router_direct_submission_if_active(
                id,
                submission,
                direct_user_raw_digest,
                expected_active.as_deref(),
                expected_generation,
                expected_workspace,
            )
        };
        let stopped = if let Ok(session_id) = &result
            && worker_stop.load(Ordering::Acquire)
        {
            let _ = worker_agent.stop_router_reply(session_id);
            true
        } else {
            false
        };
        (result, stopped)
    });

    LaunchedRouterDispatch {
        id,
        generation,
        stop,
        job,
    }
}

pub(super) enum RouterCommitEffects {
    ActiveSessionCommitted {
        clear_prompt_text: bool,
    },
    BackgroundSessionCommitted,
    FailedInActiveSession {
        notice_key: &'static str,
        clear_submission: bool,
    },
    Discarded,
}

pub(super) fn settle_router_submission_outcome(
    composer: &Entity<ComposerView>,
    result: Result<String, &'static str>,
    sessions: (Option<&str>, Option<&str>, bool),
    quotes: (
        Option<&ActiveQuote>,
        &mut Option<ActiveQuote>,
        &mut HashMap<String, ActiveQuote>,
    ),
    cx: &mut gpui::App,
) -> RouterCommitEffects {
    let (active_session, expected_active, draft_matches) = sessions;
    let (submitted_quote, active_quote, draft_quotes) = quotes;
    match result {
        Ok(session_id) if active_session == Some(session_id.as_str()) => {
            composer.update(cx, |composer, cx| {
                composer.sync_draft_context(
                    ComposerSurfaceMode::ActiveChat,
                    Some(&session_id),
                );
                composer.commit_submit_transaction(
                    if draft_matches {
                        SubmitCommitDisposition::ClearActiveSession
                    } else {
                        SubmitCommitDisposition::PreserveFollowUp
                    },
                    cx,
                );
            });
            if active_quote.as_ref() == submitted_quote {
                *active_quote = None;
            }
            if submitted_quote.is_some()
                && draft_quotes.get(&session_id) == submitted_quote
            {
                draft_quotes.remove(&session_id);
            }
            RouterCommitEffects::ActiveSessionCommitted {
                clear_prompt_text: draft_matches,
            }
        }
        Ok(session_id) => {
            // User switched context mid-send: keep the new context's
            // draft, tray, and completion state untouched while
            // clearing the submitted origin draft on disk.
            composer.update(cx, |composer, cx| {
                composer.commit_submit_transaction(
                    SubmitCommitDisposition::ClearBackgroundSession {
                        submitted_session_id: &session_id,
                        active_session_id: active_session,
                    },
                    cx,
                );
            });
            if submitted_quote.is_some()
                && draft_quotes.get(&session_id) == submitted_quote
            {
                draft_quotes.remove(&session_id);
            }
            RouterCommitEffects::BackgroundSessionCommitted
        }
        Err(notice_key) if active_session == expected_active => {
            let _ = composer.update(cx, |composer, _| {
                composer.rollback_submit_transaction()
            });
            RouterCommitEffects::FailedInActiveSession {
                notice_key,
                clear_submission: !draft_matches,
            }
        }
        _ => {
            let _ = composer.update(cx, |composer, _| {
                composer.discard_submit_transaction()
            });
            RouterCommitEffects::Discarded
        }
    }
}
