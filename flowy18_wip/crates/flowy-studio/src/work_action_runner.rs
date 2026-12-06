//! Background work-action runner entity (`resolve_pending_card`, task
//! cancellation, stop-work, attention dismissal, dead-receipt retry, and
//! delivery retry) isolated from the host panel.
//!
//! Clones `AgentHandle` (cheap `Arc`), owns its own in-flight dedup sets on a
//! real GPUI `Entity`, runs blocking agent mutations on the background executor
//! with panic isolation, fences stale completions across `reset()`, and emits
//! typed [`WorkActionOutcome`] events back to subscribers.

use std::collections::HashSet;

use flowy_agent::{
    AgentHandle, AgentUpdate, CancelOutcome, CardAction, CardActionOutcome,
    CardSelection, SessionRole, StopWorkResult, TaskTarget,
};
use gpui::{AsyncApp, Context, EventEmitter, WeakEntity};

#[derive(Clone, Debug)]
pub enum WorkActionOutcome {
    PendingCardResolved {
        session_id: String,
        root_session_id: String,
        card_id: String,
        result: Result<(), &'static str>,
        updates: Vec<AgentUpdate>,
    },
    TaskCancelled {
        result: Result<CancelOutcome, &'static str>,
        updates: Vec<AgentUpdate>,
    },
    StopWorkCompleted {
        sync_receipts: bool,
        result: Result<StopWorkResult, &'static str>,
        updates: Vec<AgentUpdate>,
    },
    AttentionDismissed {
        event_key: String,
        result: Result<(), &'static str>,
        updates: Vec<AgentUpdate>,
    },
    DeadReceiptRetried {
        result: Result<CardActionOutcome, &'static str>,
        updates: Vec<AgentUpdate>,
    },
    DeliveryRetried {
        result: Result<(), &'static str>,
        updates: Vec<AgentUpdate>,
    },
}

pub struct WorkActionRunner {
    resolving_cards: HashSet<(String, String)>,
    retrying_receipts: HashSet<String>,
    dismissing_attentions: HashSet<String>,
    retrying_delivery: Option<String>,
    generation: u64,
}

impl EventEmitter<WorkActionOutcome> for WorkActionRunner {}

fn run_agent_op<T>(
    agent: &AgentHandle,
    op: impl FnOnce(&AgentHandle) -> Result<T, &'static str>,
) -> (Result<T, &'static str>, Vec<AgentUpdate>) {
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| op(agent)))
            .unwrap_or(Err("notice.agent_failed"));
    let updates =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            agent.drain_updates()
        }))
        .unwrap_or_default();
    (outcome, updates)
}

impl WorkActionRunner {
    pub(crate) fn new() -> Self {
        Self {
            resolving_cards: HashSet::new(),
            retrying_receipts: HashSet::new(),
            dismissing_attentions: HashSet::new(),
            retrying_delivery: None,
            generation: 0,
        }
    }

    pub(crate) fn reset(&mut self, cx: &mut Context<'_, Self>) {
        self.generation = self.generation.wrapping_add(1);
        let had_state = !self.resolving_cards.is_empty()
            || !self.retrying_receipts.is_empty()
            || !self.dismissing_attentions.is_empty()
            || self.retrying_delivery.is_some();
        self.resolving_cards.clear();
        self.retrying_receipts.clear();
        self.dismissing_attentions.clear();
        self.retrying_delivery = None;
        if had_state {
            cx.notify();
        }
    }

    #[must_use]
    pub(crate) fn is_session_resolving(&self, session_id: &str) -> bool {
        self.resolving_cards
            .iter()
            .any(|(sid, _)| sid == session_id)
    }

    #[must_use]
    pub(crate) fn resolving_sessions(&self) -> HashSet<String> {
        self.resolving_cards
            .iter()
            .map(|(sid, _)| sid.clone())
            .collect()
    }

    #[must_use]
    pub(crate) const fn retrying_receipts(&self) -> &HashSet<String> {
        &self.retrying_receipts
    }

    #[must_use]
    pub(crate) const fn dismissing_attentions(&self) -> &HashSet<String> {
        &self.dismissing_attentions
    }

    #[must_use]
    pub(crate) const fn retrying_delivery(&self) -> Option<&str> {
        match &self.retrying_delivery {
            Some(session_id) => Some(session_id.as_str()),
            None => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_retrying_delivery(&mut self, session_id: Option<String>) {
        self.retrying_delivery = session_id;
    }

    #[cfg(test)]
    pub(crate) fn insert_retrying_receipt(&mut self, receipt_id: String) {
        self.retrying_receipts.insert(receipt_id);
    }

    fn clear_guard_if_current(
        runner: &WeakEntity<Self>,
        generation: u64,
        mut clear: impl FnMut(&mut Self),
        cx: &mut AsyncApp,
    ) -> bool {
        let try_clear = |clear: &mut dyn FnMut(&mut Self),
                         cx: &mut AsyncApp| {
            runner.update(cx, |runner, cx| {
                if runner.generation != generation {
                    return false;
                }
                clear(runner);
                cx.notify();
                true
            })
        };
        if let Ok(active) = try_clear(&mut clear, cx) {
            return active;
        }
        try_clear(&mut clear, cx).unwrap_or(false)
    }

    fn emit_if_current(
        runner: &WeakEntity<Self>,
        generation: u64,
        outcome: WorkActionOutcome,
        cx: &mut AsyncApp,
    ) {
        let _ = runner.update(cx, |runner, cx| {
            if runner.generation != generation {
                return;
            }
            cx.emit(outcome);
            cx.notify();
        });
    }

    pub(crate) fn resolve_pending_card(
        &mut self,
        agent: AgentHandle,
        session_id: String,
        root_session_id: String,
        card_id: String,
        selection: CardSelection,
        cx: &mut Context<'_, Self>,
    ) {
        if self.is_session_resolving(&session_id) {
            tracing::debug!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                card_id = %card_id,
                "resolve_pending_card skipped: session resolving"
            );
            return;
        }
        let guard_key = (session_id.clone(), card_id.clone());
        if !self.resolving_cards.insert(guard_key.clone()) {
            tracing::debug!(
                target: "flowy.studio.pending_card",
                session_id = %session_id,
                card_id = %card_id,
                "resolve_pending_card skipped: duplicate in-flight"
            );
            return;
        }
        let selection = match selection {
            CardSelection::ApproveTool { args_hash } => {
                let args_hash = crate::pending_card::tool_approval_args_hash(
                    &agent,
                    &session_id,
                    &card_id,
                )
                .unwrap_or(args_hash);
                CardSelection::ApproveTool { args_hash }
            }
            other => other,
        };
        let selection_kind = match &selection {
            CardSelection::ApproveTool { .. } => "approve_tool",
            CardSelection::DenyTool { .. } => "deny_tool",
            CardSelection::Disambiguate { .. } => "disambiguate",
        };
        tracing::info!(
            target: "flowy.studio.pending_card",
            session_id = %session_id,
            root_session_id = %root_session_id,
            card_id = %card_id,
            selection = selection_kind,
            "resolve_pending_card_start"
        );
        let card_id_for_job = card_id;
        let selection_kind = selection_kind.to_owned();
        let generation = self.generation;
        cx.notify();
        cx.spawn(async move |runner, cx| {
            let sid_for_job = session_id.clone();
            let (result, updates) = cx
                .background_executor()
                .spawn(async move {
                    run_agent_op(&agent, move |agent| {
                        agent.apply_card_action(CardAction::ResolveCard {
                            session_id: sid_for_job,
                            card_id: card_id_for_job,
                            selection,
                        })
                    })
                })
                .await;

            // Fence stale completions after sign-out / reset and clear the
            // in-flight guard before emitting so a later subscriber failure
            // cannot leave the session permanently resolving.
            let active = runner.update(cx, |runner, cx| {
                if runner.generation != generation {
                    return false;
                }
                runner.resolving_cards.remove(&guard_key);
                cx.notify();
                true
            });
            let active = if let Ok(v) = active {
                v
            } else {
                tracing::warn!(
                    target: "flowy.studio.pending_card",
                    session_id = %guard_key.0,
                    card_id = %guard_key.1,
                    "resolve_pending_card: primary clear failed; retrying"
                );
                let Ok(retried) = runner.update(cx, |runner, cx| {
                    if runner.generation != generation {
                        return false;
                    }
                    runner.resolving_cards.remove(&guard_key);
                    cx.notify();
                    true
                }) else {
                    tracing::warn!(
                        target: "flowy.studio.pending_card",
                        session_id = %guard_key.0,
                        card_id = %guard_key.1,
                        "resolve_pending_card: resolving_cards left uncleared (runner gone)"
                    );
                    return;
                };
                retried
            };
            if !active {
                tracing::debug!(
                    target: "flowy.studio.pending_card",
                    session_id = %guard_key.0,
                    card_id = %guard_key.1,
                    "resolve_pending_card: dropped stale completion after reset"
                );
                return;
            }

            let outcome_result = match result {
                Ok(_) => {
                    tracing::info!(
                        target: "flowy.studio.pending_card",
                        session_id = %guard_key.0,
                        card_id = %guard_key.1,
                        selection = selection_kind,
                        "resolve_pending_card_ok"
                    );
                    Ok(())
                }
                Err(notice) => {
                    tracing::warn!(
                        target: "flowy.studio.pending_card",
                        session_id = %guard_key.0,
                        card_id = %guard_key.1,
                        selection = selection_kind,
                        notice,
                        "resolve_pending_card_err"
                    );
                    Err(notice)
                }
            };

            Self::emit_if_current(
                &runner,
                generation,
                WorkActionOutcome::PendingCardResolved {
                    session_id: guard_key.0,
                    root_session_id,
                    card_id: guard_key.1,
                    result: outcome_result,
                    updates,
                },
                cx,
            );
        })
        .detach();
    }

    pub(crate) fn cancel_task_target(
        &self,
        agent: AgentHandle,
        target: TaskTarget,
        cx: &Context<'_, Self>,
    ) {
        let generation = self.generation;
        let job = cx.background_executor().spawn(async move {
            run_agent_op(&agent, move |agent| agent.cancel_task(target))
        });
        cx.spawn(async move |runner, cx| {
            let (result, updates) = job.await;
            Self::emit_if_current(
                &runner,
                generation,
                WorkActionOutcome::TaskCancelled { result, updates },
                cx,
            );
        })
        .detach();
    }

    /// Cancels a queued or active deferred acceptance receipt directly.
    pub(crate) fn cancel_receipt(
        &self,
        agent: AgentHandle,
        receipt_id: &str,
        cx: &Context<'_, Self>,
    ) {
        self.cancel_task_target(
            agent,
            TaskTarget::Receipt(receipt_id.to_owned()),
            cx,
        );
    }

    /// Requests a graceful stop for one specific session, routing strictly by
    /// session role (`Worker` -> `cancel_work`, `Router` -> `stop_router_reply`,
    /// `Standard` -> `cancel_task`) without coupling to the focused session.
    pub(crate) fn stop_session_turn(
        &self,
        agent: AgentHandle,
        session_id: &str,
        cx: &Context<'_, Self>,
    ) {
        match agent.session_role(session_id) {
            SessionRole::Worker => {
                let root_id = agent.root_session_id(session_id);
                self.cancel_child_work(agent, &root_id, session_id, cx);
            }
            SessionRole::Router => {
                self.stop_router_reply_target(agent, session_id, cx);
            }
            SessionRole::Standard => {
                self.cancel_task_target(
                    agent,
                    TaskTarget::Session(session_id.to_owned()),
                    cx,
                );
            }
        }
    }

    /// Runs a structured stop-work operation (`stop_router_reply` or
    /// `cancel_work`) on the background executor, fenced by `self.generation`.
    pub(crate) fn run_stop_work_action<F>(
        &self,
        agent: AgentHandle,
        sync_receipts: bool,
        op: F,
        cx: &Context<'_, Self>,
    ) where
        F: FnOnce(&AgentHandle) -> Result<StopWorkResult, &'static str>
            + Send
            + 'static,
    {
        let generation = self.generation;
        let job = cx
            .background_executor()
            .spawn(async move { run_agent_op(&agent, op) });
        cx.spawn(async move |runner, cx| {
            let (result, updates) = job.await;
            Self::emit_if_current(
                &runner,
                generation,
                WorkActionOutcome::StopWorkCompleted {
                    sync_receipts,
                    result,
                    updates,
                },
                cx,
            );
        })
        .detach();
    }

    /// Stops only the Router's active reply without cancelling child Workers or
    /// discarding queued follow-ups.
    pub(crate) fn stop_router_reply_target(
        &self,
        agent: AgentHandle,
        router_id: &str,
        cx: &Context<'_, Self>,
    ) {
        let rid = router_id.to_owned();
        self.run_stop_work_action(
            agent,
            false,
            move |agent| agent.stop_router_reply(&rid),
            cx,
        );
    }

    /// Cancels one specific child Worker owned by `root_session_id`, leaving
    /// the parent Router and all sibling Workers untouched.
    pub(crate) fn cancel_child_work(
        &self,
        agent: AgentHandle,
        root_session_id: &str,
        worker_id: &str,
        cx: &Context<'_, Self>,
    ) {
        let rid = root_session_id.to_owned();
        let wid = worker_id.to_owned();
        self.run_stop_work_action(
            agent,
            true,
            move |agent| agent.cancel_work(&rid, &wid),
            cx,
        );
    }

    pub(crate) fn dismiss_attention(
        &mut self,
        agent: AgentHandle,
        root_session_id: String,
        event_key: String,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.dismissing_attentions.insert(event_key.clone()) {
            return;
        }
        let generation = self.generation;
        cx.notify();
        let key_job = event_key.clone();
        let job = cx.background_executor().spawn(async move {
            run_agent_op(&agent, move |agent| {
                agent.apply_card_action(CardAction::DismissAttention {
                    session_id: root_session_id,
                    event_key: key_job,
                })
            })
        });
        cx.spawn(async move |runner, cx| {
            let (outcome, updates) = job.await;
            if !Self::clear_guard_if_current(
                &runner,
                generation,
                |runner| {
                    runner.dismissing_attentions.remove(event_key.as_str());
                },
                cx,
            ) {
                return;
            }
            Self::emit_if_current(
                &runner,
                generation,
                WorkActionOutcome::AttentionDismissed {
                    event_key,
                    result: outcome.map(|_| ()),
                    updates,
                },
                cx,
            );
        })
        .detach();
    }

    /// Requeues a `Dead` receipt through the kernel's unified card-action
    /// gateway; the kernel supersedes the old dead receipt automatically.
    pub(crate) fn retry_dead_receipt(
        &mut self,
        agent: AgentHandle,
        receipt_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let target_id = receipt_id.to_owned();
        if !self.retrying_receipts.insert(target_id.clone()) {
            return;
        }
        let generation = self.generation;
        cx.notify();
        let job_id = target_id.clone();
        let job = cx.background_executor().spawn(async move {
            run_agent_op(&agent, move |agent| {
                agent.apply_card_action(CardAction::RetryDeadReceipt {
                    receipt_id: job_id,
                })
            })
        });
        cx.spawn(async move |runner, cx| {
            let (result, updates) = job.await;
            if !Self::clear_guard_if_current(
                &runner,
                generation,
                |runner| {
                    runner.retrying_receipts.remove(target_id.as_str());
                },
                cx,
            ) {
                return;
            }
            Self::emit_if_current(
                &runner,
                generation,
                WorkActionOutcome::DeadReceiptRetried { result, updates },
                cx,
            );
        })
        .detach();
    }

    /// Retries a failed durable delivery commit for `session_id` on a
    /// background worker. Returns `true` when a new retry task was started.
    pub(crate) fn retry_delivery_for_session(
        &mut self,
        agent: AgentHandle,
        session_id: &str,
        submission_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.retrying_delivery.is_some() {
            return false;
        }
        let target = session_id.to_owned();
        self.retrying_delivery = Some(target.clone());
        let generation = self.generation;
        cx.notify();
        let job_target = target.clone();
        let job = cx.background_executor().spawn(async move {
            run_agent_op(&agent, move |agent| {
                agent.apply_card_action(CardAction::RetryDelivery {
                    session_id: job_target,
                    submission_id,
                })
            })
        });
        cx.spawn(async move |runner, cx| {
            let (result, updates) = job.await;
            if !Self::clear_guard_if_current(
                &runner,
                generation,
                |runner| {
                    if runner.retrying_delivery.as_deref()
                        == Some(target.as_str())
                    {
                        runner.retrying_delivery = None;
                    }
                },
                cx,
            ) {
                return;
            }
            Self::emit_if_current(
                &runner,
                generation,
                WorkActionOutcome::DeliveryRetried {
                    result: result.map(|_| ()),
                    updates,
                },
                cx,
            );
        })
        .detach();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[gpui::test]
    fn reset_fences_in_flight_pending_card_completion_from_emitting(
        cx: &mut gpui::TestAppContext,
    ) {
        let store_root = crate::test_support::temp_test_path(
            "work_action_runner_reset_fence",
        );
        let agent = AgentHandle::new(store_root.clone());
        let runner = cx.new(|_| WorkActionRunner::new());
        let emitted = Arc::new(AtomicUsize::new(0));
        let emitted_sub = Arc::clone(&emitted);
        let observed = Arc::new(AtomicUsize::new(0));
        let observed_sub = Arc::clone(&observed);
        let _subs = cx.update(|cx| {
            let s1 =
                cx.subscribe(&runner, move |_, _: &WorkActionOutcome, _| {
                    emitted_sub.fetch_add(1, Ordering::SeqCst);
                });
            let s2 = cx.observe(&runner, move |_, _| {
                observed_sub.fetch_add(1, Ordering::SeqCst);
            });
            (s1, s2)
        });

        runner.update(cx, |runner, cx| {
            runner.resolve_pending_card(
                agent,
                "s-stale".into(),
                "s-stale".into(),
                "card-1".into(),
                CardSelection::DenyTool { reason: None },
                cx,
            );
            assert!(runner.is_session_resolving("s-stale"));
            // Simulate sign-out resetting the runner while the detached job is in flight.
            runner.reset(cx);
            assert!(!runner.is_session_resolving("s-stale"));
        });
        cx.run_until_parked();

        assert!(
            observed.load(Ordering::SeqCst) >= 1,
            "starting/resetting work action must notify observers"
        );
        assert_eq!(
            emitted.load(Ordering::SeqCst),
            0,
            "stale pre-reset completion must not emit WorkActionOutcome"
        );
        let _ = std::fs::remove_dir_all(store_root);
    }

    #[gpui::test]
    fn reset_fences_in_flight_retry_dismiss_and_cancel_completions(
        cx: &mut gpui::TestAppContext,
    ) {
        let store_root = crate::test_support::temp_test_path(
            "work_action_runner_reset_all_actions",
        );
        let agent = AgentHandle::new(store_root.clone());
        let runner = cx.new(|_| WorkActionRunner::new());
        let emitted = Arc::new(AtomicUsize::new(0));
        let emitted_sub = Arc::clone(&emitted);
        let _sub = cx.update(|cx| {
            cx.subscribe(&runner, move |_, _: &WorkActionOutcome, _| {
                emitted_sub.fetch_add(1, Ordering::SeqCst);
            })
        });

        runner.update(cx, |runner, cx| {
            runner.dismiss_attention(
                agent.clone(),
                "s-stale".into(),
                "evt-1".into(),
                cx,
            );
            runner.retry_dead_receipt(agent.clone(), "rcpt-1", cx);
            assert!(runner.retry_delivery_for_session(
                agent.clone(),
                "s-stale",
                None,
                cx,
            ));
            assert!(!runner.retry_delivery_for_session(
                agent.clone(),
                "s-other",
                None,
                cx,
            ));
            runner.cancel_task_target(
                agent,
                TaskTarget::Session("s-stale".into()),
                cx,
            );
            assert!(runner.dismissing_attentions().contains("evt-1"));
            assert!(runner.retrying_receipts().contains("rcpt-1"));
            assert_eq!(runner.retrying_delivery(), Some("s-stale"));

            runner.reset(cx);
            assert!(runner.dismissing_attentions().is_empty());
            assert!(runner.retrying_receipts().is_empty());
            assert_eq!(runner.retrying_delivery(), None);
        });
        cx.run_until_parked();

        assert_eq!(
            emitted.load(Ordering::SeqCst),
            0,
            "stale pre-reset work actions must not emit WorkActionOutcome"
        );
        let _ = std::fs::remove_dir_all(store_root);
    }
}
