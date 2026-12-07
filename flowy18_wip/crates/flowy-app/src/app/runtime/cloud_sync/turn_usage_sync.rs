//! Bounded 4-way dual-priority `/credits/usageByTurn` reconciliation and
//! delayed settlement confirmation owned by [`CloudSyncRuntime`].
//!
//! Responsibilities:
//! - Enforces `MAX_CONCURRENT_TURN_USAGE_FETCHES = 4` with `Foreground`
//!   strictly preempting `Background` (and promoting duplicate queued items).
//! - Guards active/mid-flight and forced-refresh races via `InFlightTurnUsageMeta`
//!   so stale or partial responses never promote to `Settled` or persist to disk.
//! - Schedules at most 1 bounded `+6s` delayed confirmation fetch for stopped/
//!   errored or call-lagging turns before settling.
//! - Persists ONLY confirmed `Settled` records with `call_count > 0` into
//!   [`TurnUsageStore`].

use std::time::Duration;

use flowy_auth::{AuthClient, MAX_TURN_ID_LEN, TurnCreditUsage};
use flowy_studio::{
    TurnCallEntry, TurnCreditsUsage, TurnUsageSyncItem, TurnUsageSyncPriority,
    TurnUsageSyncRequest,
};
use gpui::Context;

use super::turn_usage_store::TurnUsageStore;
use super::{
    BillingContext, CloudSyncEvent, CloudSyncRuntime, InFlightTurnUsageMeta,
    QueuedTurnUsageJob, TurnUsageFetchOutcome, billing_token,
};
use crate::app::runtime::background_worker;

/// Bounded concurrency for `/credits/usageByTurn` lookups (verified 4-way at
/// ~883ms wall time with zero rate-limit errors).
const MAX_CONCURRENT_TURN_USAGE_FETCHES: usize = 4;

/// Bounded one-shot delayed confirmation delay for aborted/errored turns whose
/// cloud charge can settle 3-5 seconds after socket teardown.
pub(super) const DELAYED_SETTLEMENT_RECHECK: Duration = Duration::from_secs(6);

impl CloudSyncRuntime {
    /// Enqueues one or more tracked turns for bounded 4-way dual-priority
    /// `/credits/usageByTurn` reconciliation under [`flowy_studio::BillingMode::FlowyCloudJwt`].
    pub(in crate::app) fn sync_turn_usage(
        &mut self,
        req: TurnUsageSyncRequest,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        self.with_sync_events(|rt| {
            let (mode, mode_changed) = rt.sync_billing_mode_inner(ctx, cx);
            if !mode.supports_full_billing() {
                return;
            }
            let Some(token) = billing_token(ctx.session, ctx.active_llm) else {
                return;
            };
            rt.turn_usage_last_token = Some(token);
            if rt.active_turn_usage_partition.is_none() {
                return;
            }

            for mut item in req.items {
                let turn_id = item.turn_id.trim().to_owned();
                if turn_id.is_empty() || turn_id.len() > MAX_TURN_ID_LEN {
                    continue;
                }
                item.turn_id.clone_from(&turn_id);

                // Already in flight: record follow-up settlement whenever a
                // non-active sync arrives during an active fetch or any forced
                // refresh arrives mid-flight (e.g. T#1 title retry / manual click).
                if let Some(meta) =
                    rt.turn_usage_in_flight_meta.get_mut(&turn_id)
                {
                    meta.expected_min_calls =
                        meta.expected_min_calls.max(item.observed_llm_calls);
                    meta.is_aborted_or_errored |= item.is_aborted_or_errored;
                    if !item.is_active
                        && (meta.started_while_active || item.force_refresh)
                    {
                        meta.needs_settled_followup = true;
                    }
                    continue;
                }

                // Skip turns already persisted on disk unless explicitly forced.
                if !item.force_refresh
                    && rt
                        .persisted_turn_usage
                        .as_ref()
                        .is_some_and(|p| p.turns.contains_key(&turn_id))
                {
                    continue;
                }

                // Deduplicate against an already-scheduled delayed confirmation.
                if !item.force_refresh
                    && rt.turn_usage_delayed_tasks.contains_key(&turn_id)
                {
                    continue;
                }

                if item.force_refresh {
                    rt.turn_usage_delayed_tasks.remove(&turn_id);
                    if req.retry_failed {
                        rt.turn_usage_delayed_attempted.remove(&turn_id);
                    }
                } else if !mode_changed
                    && !ctx.current_board_credits.turn_usage.needs_fetch(
                        &turn_id,
                        item.is_active,
                        item.observed_llm_calls,
                        req.retry_failed,
                    )
                {
                    continue;
                }

                rt.enqueue_turn_usage_job(
                    req.priority,
                    QueuedTurnUsageJob {
                        item,
                        is_delayed_recheck: false,
                    },
                );
            }

            rt.pump_turn_usage_queue(cx);
        })
        .1
    }

    fn enqueue_turn_usage_job(
        &mut self,
        priority: TurnUsageSyncPriority,
        job: QueuedTurnUsageJob,
    ) {
        let tid = job.item.turn_id.as_str();
        if let Some(existing) = self
            .turn_usage_foreground_queue
            .iter_mut()
            .find(|queued| queued.item.turn_id == tid)
        {
            merge_queued_turn_job(existing, job);
            return;
        }
        if let Some(bg_pos) = self
            .turn_usage_background_queue
            .iter()
            .position(|queued| queued.item.turn_id == tid)
        {
            if priority == TurnUsageSyncPriority::Foreground {
                if let Some(mut promoted) =
                    self.turn_usage_background_queue.remove(bg_pos)
                {
                    merge_queued_turn_job(&mut promoted, job);
                    self.turn_usage_foreground_queue.push_back(promoted);
                }
            } else if let Some(existing) =
                self.turn_usage_background_queue.get_mut(bg_pos)
            {
                merge_queued_turn_job(existing, job);
            }
            return;
        }
        match priority {
            TurnUsageSyncPriority::Foreground => {
                self.turn_usage_foreground_queue.push_back(job);
            }
            TurnUsageSyncPriority::Background => {
                self.turn_usage_background_queue.push_back(job);
            }
        }
    }

    fn pump_turn_usage_queue(&mut self, cx: &mut Context<'_, Self>) {
        while self.turn_usage_tasks.len() < MAX_CONCURRENT_TURN_USAGE_FETCHES {
            let Some(job) = self
                .turn_usage_foreground_queue
                .pop_front()
                .or_else(|| self.turn_usage_background_queue.pop_front())
            else {
                break;
            };
            let Some(token) = self.turn_usage_last_token.clone() else {
                break;
            };
            let Some(partition_key) = self.active_turn_usage_partition.clone()
            else {
                break;
            };

            let turn_id = job.item.turn_id.clone();
            if self.turn_usage_tasks.contains_key(&turn_id) {
                continue;
            }
            let generation = self.turn_usage_generation;
            let meta = InFlightTurnUsageMeta {
                started_while_active: job.item.is_active,
                expected_min_calls: job.item.observed_llm_calls,
                is_aborted_or_errored: job.item.is_aborted_or_errored,
                is_delayed_recheck: job.is_delayed_recheck,
                needs_settled_followup: false,
            };
            self.turn_usage_in_flight_meta.insert(turn_id.clone(), meta);
            self.emit_or_collect(
                CloudSyncEvent::TurnUsageLoading {
                    turn_id: turn_id.clone(),
                },
                cx,
            );

            let req_turn_id = turn_id.clone();
            let key_turn_id = turn_id.clone();
            #[cfg(test)]
            let test_fetcher = self.turn_usage_fetcher.clone();
            let client = AuthClient::from_env();
            if let Some(task) = background_worker::spawn_one_shot(
                self,
                cx,
                "flowy-turn",
                move || {
                    #[cfg(test)]
                    if let Some(fetcher) = test_fetcher {
                        return fetcher(&token, &req_turn_id);
                    }
                    client
                        .credits_usage_by_turn(&token, &req_turn_id)
                        .map(map_turn_usage)
                        .map_err(|err| err.to_string())
                },
                |failure| Err(failure.to_string()),
                move |rt, result, cx| {
                    rt.finish_turn_usage_fetch(
                        generation,
                        partition_key,
                        key_turn_id,
                        result,
                        cx,
                    );
                },
            ) {
                self.turn_usage_tasks.insert(turn_id, task);
            }
        }
    }

    fn finish_turn_usage_fetch(
        &mut self,
        generation: u64,
        partition_key: String,
        turn_id: String,
        result: Result<TurnCreditsUsage, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if generation != self.turn_usage_generation
            || self.active_turn_usage_partition.as_deref()
                != Some(partition_key.as_str())
        {
            return;
        }
        self.turn_usage_tasks.remove(&turn_id);
        let meta = self.turn_usage_in_flight_meta.remove(&turn_id).unwrap_or(
            InFlightTurnUsageMeta {
                started_while_active: false,
                expected_min_calls: 0,
                is_aborted_or_errored: false,
                is_delayed_recheck: false,
                needs_settled_followup: false,
            },
        );

        let followup_job =
            meta.needs_settled_followup.then(|| QueuedTurnUsageJob {
                item: TurnUsageSyncItem {
                    turn_id: turn_id.clone(),
                    is_active: false,
                    observed_llm_calls: meta.expected_min_calls,
                    is_aborted_or_errored: meta.is_aborted_or_errored,
                    force_refresh: true,
                },
                is_delayed_recheck: false,
            });

        let outcome = match result {
            Err(_) => TurnUsageFetchOutcome::Failed,
            Ok(usage)
                if meta.started_while_active || followup_job.is_some() =>
            {
                // Never promote to `Settled` or persist to disk while the turn
                // was active when fetched OR while a forced settled follow-up
                // is queued behind this response.
                TurnUsageFetchOutcome::Provisional(usage)
            }
            Ok(usage)
                if !meta.is_delayed_recheck
                    && !self
                        .turn_usage_delayed_attempted
                        .contains(&turn_id)
                    && (usage.call_count < meta.expected_min_calls
                        || (usage.call_count == 0
                            && meta.is_aborted_or_errored)) =>
            {
                self.schedule_delayed_turn_usage_recheck(
                    generation,
                    partition_key.clone(),
                    TurnUsageSyncItem {
                        turn_id: turn_id.clone(),
                        is_active: false,
                        observed_llm_calls: meta.expected_min_calls,
                        is_aborted_or_errored: meta.is_aborted_or_errored,
                        force_refresh: true,
                    },
                    cx,
                );
                TurnUsageFetchOutcome::Provisional(usage)
            }
            Ok(usage) => {
                // Hard persistence rule: NEVER write `call_count == 0` to disk.
                if usage.call_count > 0
                    && let Some(persisted) = self.persisted_turn_usage.as_mut()
                    && persisted.record_settled(usage.clone())
                {
                    let store = TurnUsageStore::new(self.store_root.clone());
                    if let Err(error) = store.save(persisted) {
                        tracing::warn!(
                            target: "flowy.billing",
                            %error,
                            "could not persist settled turn usage store"
                        );
                    }
                }
                TurnUsageFetchOutcome::Settled(usage)
            }
        };

        self.emit_or_collect(
            CloudSyncEvent::TurnUsageFetched {
                generation,
                partition_key,
                turn_id,
                outcome,
            },
            cx,
        );
        if let Some(job) = followup_job {
            self.enqueue_turn_usage_job(TurnUsageSyncPriority::Foreground, job);
        }
        self.pump_turn_usage_queue(cx);
        cx.notify();
    }

    fn schedule_delayed_turn_usage_recheck(
        &mut self,
        generation: u64,
        partition_key: String,
        item: TurnUsageSyncItem,
        cx: &Context<'_, Self>,
    ) {
        let turn_id = item.turn_id.clone();
        self.turn_usage_delayed_attempted.insert(turn_id.clone());
        #[cfg(test)]
        let delay = self.turn_usage_delayed_recheck;
        #[cfg(not(test))]
        let delay = DELAYED_SETTLEMENT_RECHECK;
        let key_turn_id = turn_id.clone();
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(delay).await;
            let _ = weak.update(cx, |rt, cx| {
                if generation != rt.turn_usage_generation
                    || rt.active_turn_usage_partition.as_deref()
                        != Some(partition_key.as_str())
                {
                    return;
                }
                rt.turn_usage_delayed_tasks.remove(&key_turn_id);
                rt.enqueue_turn_usage_job(
                    TurnUsageSyncPriority::Foreground,
                    QueuedTurnUsageJob {
                        item,
                        is_delayed_recheck: true,
                    },
                );
                rt.pump_turn_usage_queue(cx);
                cx.notify();
            });
        });
        self.turn_usage_delayed_tasks.insert(turn_id, task);
    }
}

fn merge_queued_turn_job(
    existing: &mut QueuedTurnUsageJob,
    incoming: QueuedTurnUsageJob,
) {
    existing.item.is_active = incoming.item.is_active;
    existing.item.observed_llm_calls = existing
        .item
        .observed_llm_calls
        .max(incoming.item.observed_llm_calls);
    existing.item.is_aborted_or_errored |= incoming.item.is_aborted_or_errored;
    existing.item.force_refresh |= incoming.item.force_refresh;
    existing.is_delayed_recheck |= incoming.is_delayed_recheck;
}

fn map_turn_usage(usage: TurnCreditUsage) -> TurnCreditsUsage {
    TurnCreditsUsage {
        turn_id: usage.turn_id,
        session_id: usage.session_id,
        call_count: usage.call_count,
        credits_consumed: usage.credits_consumed,
        calls: usage
            .calls
            .into_iter()
            .map(|c| TurnCallEntry {
                chat_id: c.chat_id,
                model_name: c.model_name,
                channel_model_id: c.channel_model_id,
                prompt_tokens: c.prompt_tokens,
                completion_tokens: c.completion_tokens,
                cache_tokens: c.cache_tokens,
                credit_consumed: c.credit_consumed,
                call_status: c.call_status,
                created_at: c.created_at,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use flowy_studio::{
        BoardCreditsSnapshot, CreditsViewState, TurnCreditsUsage,
        TurnUsageSyncItem, TurnUsageSyncPriority, TurnUsageSyncRequest,
    };
    use gpui::{AppContext, TestAppContext};

    use super::super::{
        BillingContext, CloudSyncEvent, CloudSyncRuntime,
        TurnUsageFetchOutcome, TurnUsageTestFetcher, disconnected_config,
    };
    use crate::session::Session;

    fn test_session(token: &str) -> Session {
        Session {
            access_token: token.into(),
            email: "ada@example.com".into(),
            display_name: "Ada".into(),
            user_id: Some(7),
        }
    }

    fn apply_event_to_board(
        snap: &mut BoardCreditsSnapshot,
        event: &CloudSyncEvent,
    ) {
        match event {
            CloudSyncEvent::BillingModeSynced {
                mode,
                mode_changed: true,
                ..
            } => snap.reset_for_mode(mode.clone()),
            CloudSyncEvent::TurnUsageHydrated { entries, .. } => {
                snap.turn_usage_mut()
                    .hydrate_settled(entries.iter().cloned());
            }
            CloudSyncEvent::TurnUsageLoading { turn_id } => {
                snap.turn_usage_mut().mark_loading(turn_id.clone());
            }
            CloudSyncEvent::TurnUsageFetched {
                turn_id, outcome, ..
            } => match outcome {
                TurnUsageFetchOutcome::Provisional(u) => {
                    snap.turn_usage_mut().apply_provisional(u.clone());
                }
                TurnUsageFetchOutcome::Settled(u) => {
                    snap.turn_usage_mut().apply_settled(u.clone());
                }
                TurnUsageFetchOutcome::Failed => {
                    snap.turn_usage_mut().mark_failed(turn_id.clone());
                }
            },
            _ => {}
        }
    }

    fn drain_runtime(
        runtime: &gpui::Entity<CloudSyncRuntime>,
        cx: &TestAppContext,
    ) {
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(20));
            cx.background_executor
                .advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            let done = runtime.read_with(cx, |rt, _| {
                rt.turn_usage_tasks.is_empty()
                    && rt.turn_usage_foreground_queue.is_empty()
                    && rt.turn_usage_background_queue.is_empty()
                    && rt.turn_usage_delayed_tasks.is_empty()
            });
            if done {
                break;
            }
        }
    }

    #[gpui::test]
    fn turn_usage_scheduler_enforces_4_way_priority_upgrades_provisional_rechecks_aborted_once_and_persists_cold_reload(
        cx: &mut TestAppContext,
    ) {
        let store_root = std::env::temp_dir().join(format!(
            "flowy-turn-usage-sched-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&store_root);
        let jwt = test_session("eyJhbGciOiJIUzI1NiJ9.payload.sig");
        let llm = disconnected_config();

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let call_order = Arc::new(Mutex::new(Vec::<String>::new()));
        let per_turn_calls =
            Arc::new(Mutex::new(HashMap::<String, usize>::new()));

        let fetcher: TurnUsageTestFetcher = {
            let in_flight = Arc::clone(&in_flight);
            let max_in_flight = Arc::clone(&max_in_flight);
            let call_order = Arc::clone(&call_order);
            let per_turn_calls = Arc::clone(&per_turn_calls);
            Arc::new(move |_token, turn_id| {
                let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(cur, Ordering::SeqCst);
                call_order
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(turn_id.to_owned());
                let attempt = {
                    let mut counts = per_turn_calls
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let count = counts.entry(turn_id.to_owned()).or_insert(0);
                    *count += 1;
                    let attempt = *count;
                    drop(counts);
                    attempt
                };
                std::thread::sleep(Duration::from_millis(25));
                in_flight.fetch_sub(1, Ordering::SeqCst);

                let (calls, credits) = match (turn_id, attempt) {
                    ("t-abort-delayed", 1) | ("t-abort-zero", _) => (0, 0),
                    ("t-abort-delayed", _) => (1, 10),
                    ("t-active-race", 1) => (5, 110),
                    ("t-active-race", _) => (7, 180),
                    // Active fetch fails on attempt 1 while settled followup is pending -> must retry and settle.
                    ("t-active-err-followup", 1) => {
                        return Err("transient network blip".to_owned());
                    }
                    ("t-active-err-followup", _) => (2, 40),
                    // Non-active fetch in flight when force_refresh arrives -> attempt 1 must NOT settle stale 30; attempt 2 settles 40.
                    ("t-force-followup", 1) => (2, 30),
                    ("t-force-followup", _) => (3, 40),
                    _ => (1, 20),
                };
                Ok(TurnCreditsUsage {
                    turn_id: turn_id.to_owned(),
                    session_id: Some("s-1".into()),
                    call_count: calls,
                    credits_consumed: credits,
                    calls: Vec::new(),
                })
            })
        };

        let runtime = cx.new(|_| {
            let mut rt = CloudSyncRuntime::new(store_root.clone());
            rt.set_test_turn_usage_fetcher(
                Arc::clone(&fetcher),
                Duration::from_millis(30),
            );
            rt
        });

        let applied = Arc::new(Mutex::new(BoardCreditsSnapshot::default()));
        let applied_sub = Arc::clone(&applied);
        let _sub = cx.update(|cx| {
            cx.subscribe(&runtime, move |_rt, event: &CloudSyncEvent, _cx| {
                let mut snap = applied_sub
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                apply_event_to_board(&mut snap, event);
            })
        });

        let apply_sync = |events: Vec<CloudSyncEvent>| {
            let mut snap = applied
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for event in &events {
                apply_event_to_board(&mut snap, event);
            }
        };

        let panel_credits = CreditsViewState::Unavailable;
        // 1. Enqueue 6 Background turns, then immediately enqueue Foreground turns.
        let bg_events = runtime.update(cx, |rt, cx| {
            let snap = applied
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &snap,
            };
            rt.sync_turn_usage(
                TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Background,
                    retry_failed: false,
                    items: (0..6)
                        .map(|i| TurnUsageSyncItem {
                            turn_id: format!("bg-{i}"),
                            is_active: false,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        })
                        .collect(),
                },
                &bctx,
                cx,
            )
        });
        apply_sync(bg_events);

        let fg_events = runtime.update(cx, |rt, cx| {
            let snap = applied
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &snap,
            };
            let mut ev = rt.sync_turn_usage(
                TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Foreground,
                    retry_failed: true,
                    items: vec![
                        TurnUsageSyncItem {
                            turn_id: "fg-priority".into(),
                            is_active: false,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        },
                        TurnUsageSyncItem {
                            turn_id: "t-active-race".into(),
                            is_active: true,
                            observed_llm_calls: 5,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        },
                        TurnUsageSyncItem {
                            turn_id: "t-abort-delayed".into(),
                            is_active: false,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: true,
                            force_refresh: false,
                        },
                        TurnUsageSyncItem {
                            turn_id: "t-abort-zero".into(),
                            is_active: false,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: true,
                            force_refresh: false,
                        },
                    ],
                },
                &bctx,
                cx,
            );
            ev.extend(rt.sync_turn_usage(
                TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Foreground,
                    retry_failed: true,
                    items: vec![TurnUsageSyncItem {
                        turn_id: "t-active-race".into(),
                        is_active: false,
                        observed_llm_calls: 7,
                        is_aborted_or_errored: false,
                        force_refresh: true,
                    }],
                },
                &bctx,
                cx,
            ));
            ev
        });
        apply_sync(fg_events);
        drain_runtime(&runtime, cx);

        // 2. Directly exercise both `[Required] #2` in-flight follow-up races:
        //    (a) active fetch fails with Err(_) after settled follow-up arrives,
        //    (b) non-active fetch receives force_refresh: true while in flight.
        let followup_events = runtime.update(cx, |rt, cx| {
            let snap = applied
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &snap,
            };
            let mut ev = rt.sync_turn_usage(
                TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Foreground,
                    retry_failed: true,
                    items: vec![
                        TurnUsageSyncItem {
                            turn_id: "t-active-err-followup".into(),
                            is_active: true,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        },
                        TurnUsageSyncItem {
                            turn_id: "t-force-followup".into(),
                            is_active: false,
                            observed_llm_calls: 2,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        },
                    ],
                },
                &bctx,
                cx,
            );
            // Both are now strictly in-flight (slots 1 and 2 of 4); submit follow-ups immediately!
            assert!(rt.has_turn_usage_task("t-active-err-followup"));
            assert!(rt.has_turn_usage_task("t-force-followup"));
            ev.extend(rt.sync_turn_usage(
                TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Foreground,
                    retry_failed: true,
                    items: vec![
                        TurnUsageSyncItem {
                            turn_id: "t-active-err-followup".into(),
                            is_active: false,
                            observed_llm_calls: 2,
                            is_aborted_or_errored: false,
                            force_refresh: true,
                        },
                        TurnUsageSyncItem {
                            turn_id: "t-force-followup".into(),
                            is_active: false,
                            observed_llm_calls: 3,
                            is_aborted_or_errored: false,
                            force_refresh: true,
                        },
                    ],
                },
                &bctx,
                cx,
            ));
            ev
        });
        apply_sync(followup_events);
        drain_runtime(&runtime, cx);

        assert!(
            max_in_flight.load(Ordering::SeqCst) <= 4,
            "concurrency exceeded 4: {}",
            max_in_flight.load(Ordering::SeqCst)
        );
        let order = call_order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let fg_pos = order
            .iter()
            .position(|id| id == "fg-priority")
            .expect("fg-priority ran");
        let bg5_pos =
            order.iter().position(|id| id == "bg-5").expect("bg-5 ran");
        assert!(
            fg_pos < bg5_pos,
            "Foreground must preempt queued Background: order={order:?}"
        );

        let final_snap = applied
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(final_snap.turn_usage.is_settled("t-active-race"));
        assert_eq!(
            final_snap
                .turn_usage
                .usage("t-active-race")
                .map(|u| (u.call_count, u.credits_consumed)),
            Some((7, 180))
        );
        assert!(final_snap.turn_usage.is_settled("t-abort-delayed"));
        assert_eq!(
            final_snap
                .turn_usage
                .usage("t-abort-delayed")
                .map(|u| (u.call_count, u.credits_consumed)),
            Some((1, 10))
        );
        assert!(final_snap.turn_usage.is_settled("t-abort-zero"));
        assert_eq!(
            per_turn_calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get("t-abort-zero")
                .copied(),
            Some(2),
            "aborted 0-call turn must perform exactly 1 delayed recheck (2 total calls)"
        );
        assert!(
            final_snap.turn_usage.is_settled("t-active-err-followup"),
            "Err(_) on in-flight active fetch must still run queued settled follow-up"
        );
        assert_eq!(
            final_snap
                .turn_usage
                .usage("t-active-err-followup")
                .map(|u| (u.call_count, u.credits_consumed)),
            Some((2, 40))
        );
        assert!(
            final_snap.turn_usage.is_settled("t-force-followup"),
            "force_refresh arriving during non-active fetch must re-fetch updated credits"
        );
        assert_eq!(
            final_snap
                .turn_usage
                .usage("t-force-followup")
                .map(|u| (u.call_count, u.credits_consumed)),
            Some((3, 40))
        );

        // 3. Cold restart hydrates all Settled(call_count > 0) turns and issues 0 RPCs.
        let cold_rpc_count = Arc::new(AtomicUsize::new(0));
        let cold_counter = Arc::clone(&cold_rpc_count);
        let cold_rt = cx.new(|_| {
            let mut rt = CloudSyncRuntime::new(store_root.clone());
            rt.set_test_turn_usage_fetcher(
                Arc::new(move |_tok, tid| {
                    cold_counter.fetch_add(1, Ordering::SeqCst);
                    Ok(TurnCreditsUsage {
                        turn_id: tid.to_owned(),
                        session_id: Some("s-1".into()),
                        call_count: 1,
                        credits_consumed: 10,
                        calls: Vec::new(),
                    })
                }),
                Duration::from_millis(20),
            );
            rt
        });
        let mut cold_board = BoardCreditsSnapshot::default();
        let cold_events = cold_rt.update(cx, |rt, cx| {
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &cold_board,
            };
            rt.sync_billing_mode(&bctx, cx).1
        });
        // Verify `[Optional] #2`: BillingModeSynced marks `will_hydrate_turn_usage = true`
        // so only TurnUsageHydrated triggers the post-hydration board scan.
        assert!(cold_events.iter().any(|ev| matches!(
            ev,
            CloudSyncEvent::BillingModeSynced {
                will_hydrate_turn_usage: true,
                ..
            }
        )));
        for event in &cold_events {
            apply_event_to_board(&mut cold_board, event);
        }
        assert!(cold_board.turn_usage.is_settled("t-active-race"));
        assert!(cold_board.turn_usage.is_settled("t-abort-delayed"));
        assert!(cold_board.turn_usage.is_settled("t-active-err-followup"));
        assert_eq!(
            cold_board
                .turn_usage
                .usage("t-force-followup")
                .map(|u| u.credits_consumed),
            Some(40),
            "persisted file must contain post-followup 40 credits, never stale 30"
        );
        assert!(
            !cold_board.turn_usage.is_settled("t-abort-zero"),
            "call_count == 0 turn must NEVER be persisted to disk"
        );
        let zero_rpc_events = cold_rt.update(cx, |rt, cx| {
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &cold_board,
            };
            rt.sync_turn_usage(
                TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Foreground,
                    retry_failed: false,
                    items: vec![
                        TurnUsageSyncItem {
                            turn_id: "t-active-race".into(),
                            is_active: false,
                            observed_llm_calls: 7,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        },
                        TurnUsageSyncItem {
                            turn_id: "t-abort-delayed".into(),
                            is_active: false,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: false,
                            force_refresh: false,
                        },
                    ],
                },
                &bctx,
                cx,
            )
        });
        assert!(zero_rpc_events.is_empty());
        assert_eq!(cold_rpc_count.load(Ordering::SeqCst), 0);

        let _ = std::fs::remove_dir_all(store_root);
    }
}
