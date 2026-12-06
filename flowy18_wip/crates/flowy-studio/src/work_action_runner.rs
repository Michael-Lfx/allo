//! Background work-action runner entity (`resolve_pending_card`, and later
//! cancellation/retry/dismissal tasks) isolated from `StudioPanel`.
//!
//! Clones `AgentHandle` (cheap `Arc`), owns its own in-flight dedup sets on a
//! real GPUI `Entity`, runs blocking agent mutations on the background executor
//! with panic isolation, and emits typed [`WorkActionOutcome`] events back to
//! `StudioPanel`.

use flowy_agent::{AgentHandle, AgentUpdate, CardAction, CardSelection};
use gpui::{Context, EventEmitter};
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub enum WorkActionOutcome {
    PendingCardResolved {
        session_id: String,
        root_session_id: String,
        card_id: String,
        result: Result<(), &'static str>,
        updates: Vec<AgentUpdate>,
    },
}

pub struct WorkActionRunner {
    resolving_cards: HashSet<(String, String)>,
    generation: u64,
}

impl EventEmitter<WorkActionOutcome> for WorkActionRunner {}

impl WorkActionRunner {
    pub(crate) fn new() -> Self {
        Self {
            resolving_cards: HashSet::new(),
            generation: 0,
        }
    }

    pub(crate) fn reset(&mut self, cx: &mut Context<'_, Self>) {
        self.generation = self.generation.wrapping_add(1);
        if !self.resolving_cards.is_empty() {
            self.resolving_cards.clear();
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
                    let outcome = std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| {
                            agent.apply_card_action(CardAction::ResolveCard {
                                session_id: sid_for_job,
                                card_id: card_id_for_job,
                                selection,
                            })
                        }),
                    )
                    .unwrap_or(Err("notice.agent_failed"));
                    let updates = std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| agent.drain_updates()),
                    )
                    .unwrap_or_default();
                    (outcome, updates)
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

            let _ = runner.update(cx, |runner, cx| {
                if runner.generation != generation {
                    return;
                }
                cx.emit(WorkActionOutcome::PendingCardResolved {
                    session_id: guard_key.0,
                    root_session_id,
                    card_id: guard_key.1,
                    result: outcome_result,
                    updates,
                });
                cx.notify();
            });
        })
        .detach();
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
}
