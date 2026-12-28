//! Studio submits only explicit Work revisions and bound creation sessions.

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

fn new_submission_id() -> u128 {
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

pub(super) enum PromptSubmissionPlan {
    ReadOnly,
    Reject(&'static str),
    ReviseWork {
        target: ActiveRevisionTarget,
        rev_brief: String,
    },
    DeferOpus {
        session_id: String,
        submission: PromptSubmission,
    },
    SubmitOpus {
        session_id: String,
        submission: PromptSubmission,
        direct_user_raw_digest: Option<[u8; 32]>,
    },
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
    let active_session = agent.active_session_id();
    if let Some(sid) = active_session.as_deref() {
        if agent.session_role(sid) == SessionRole::Standard {
            return PromptSubmissionPlan::ReadOnly;
        }
        if let Some(notice) = agent.session_route_status(sid).rejection_notice()
        {
            return PromptSubmissionPlan::Reject(notice);
        }
    } else if !agent.can_send_new_session_route() {
        return PromptSubmissionPlan::Reject(
            "notice.route_identity_unverified",
        );
    }
    // A free-form draft, a project directory, or an existing Router alone
    // cannot authorize a Studio send. Only the creation catalog can.
    let Some(session_id) = active_session.filter(|sid| {
        agent.creation_enabled()
            && agent.session_role(sid) == SessionRole::Router
    }) else {
        return PromptSubmissionPlan::ReadOnly;
    };
    let Some(bound) = agent.session_opus(&session_id) else {
        return PromptSubmissionPlan::ReadOnly;
    };
    if submission.references.iter().any(|reference| {
        matches!(reference, ContextReference::Opus { opus_id, .. } if opus_id != &bound)
    }) {
        return PromptSubmissionPlan::Reject("creation.session_has_opus");
    }
    if let Some(target) = revision_target {
        if target.root_session_id != session_id {
            return PromptSubmissionPlan::Reject(
                "notice.work_cross_root_blocked",
            );
        }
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
    if catalog_loading {
        return PromptSubmissionPlan::DeferOpus {
            session_id,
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
    let direct_user_raw_digest = raw_plain_text
        .filter(|raw| {
            raw.as_str() == submission.text.as_str()
                && flowy_agent::is_plain_text_submission(&submission)
        })
        .map(|raw| flowy_agent::sha256_bytes(raw.as_bytes()));
    PromptSubmissionPlan::SubmitOpus {
        session_id,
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
        agent.revise_opus_work(
            &target.root_session_id,
            &target.work_id,
            &rev_brief,
            &req_id,
        )
    })
}

pub(super) fn defer_opus(
    agent: &AgentHandle,
    composer: &Entity<ComposerView>,
    target: (&str, PromptSubmission),
    draft_overrides: (Option<&flowy_ui::InputContent>, Option<ActiveQuote>),
    draft_quotes: &mut HashMap<String, ActiveQuote>,
    cx: &mut gpui::App,
) -> Result<(), &'static str> {
    let (session_id, submission) = target;
    let (pending_override, submitted_quote) = draft_overrides;
    let receipt = agent.accept_opus_submission(session_id, submission)?;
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
    draft_quotes.remove(session_id);
    Ok(())
}

pub(super) struct OpusSubmission {
    pub id: u128,
    pub generation: u64,
    pub stop: Arc<AtomicBool>,
    pub job: Task<(Result<String, &'static str>, bool)>,
}

impl OpusSubmission {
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

pub(super) type OpusPayload<'a> = (
    PromptSubmission,
    Option<[u8; 32]>,
    String,
    Option<&'a flowy_ui::InputContent>,
    Option<ActiveQuote>,
);

pub(super) fn submit_opus(
    slots: (
        &mut Option<u128>,
        &mut u64,
        &mut bool,
        &mut Option<Arc<AtomicBool>>,
    ),
    composer: &Entity<ComposerView>,
    agent: &AgentHandle,
    payload: OpusPayload<'_>,
    executor: &BackgroundExecutor,
    cx: &mut gpui::App,
) -> OpusSubmission {
    let (submission_slot, gen_slot, pending_slot, stop_slot) = slots;
    let (
        submission,
        direct_user_raw_digest,
        session_id,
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

    let worker_agent = agent.clone();
    let worker_stop = Arc::clone(&stop);
    let job = executor.spawn(async move {
        let result = if worker_stop.load(Ordering::Acquire) {
            Err("notice.agent_busy")
        } else {
            worker_agent.submit_opus_submission(
                id,
                submission,
                direct_user_raw_digest,
                &session_id,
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

    OpusSubmission {
        id,
        generation,
        stop,
        job,
    }
}

pub(super) enum OpusCommitEffects {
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

pub(super) fn settle_opus_submission(
    composer: &Entity<ComposerView>,
    result: Result<String, &'static str>,
    sessions: (Option<&str>, &str, bool),
    quotes: (
        Option<&ActiveQuote>,
        &mut Option<ActiveQuote>,
        &mut HashMap<String, ActiveQuote>,
    ),
    cx: &mut gpui::App,
) -> OpusCommitEffects {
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
            OpusCommitEffects::ActiveSessionCommitted {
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
            OpusCommitEffects::BackgroundSessionCommitted
        }
        Err(notice_key) if active_session == Some(expected_active) => {
            let _ = composer.update(cx, |composer, _| {
                composer.rollback_submit_transaction()
            });
            OpusCommitEffects::FailedInActiveSession {
                notice_key,
                clear_submission: !draft_matches,
            }
        }
        _ => {
            let _ = composer.update(cx, |composer, _| {
                composer.discard_submit_transaction()
            });
            OpusCommitEffects::Discarded
        }
    }
}
