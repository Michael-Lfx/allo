//! Cloud balance, daily check-in, Progress Board dataset fetches, per-turn
//! credit attribution, and `flowy_auth` -> `flowy_studio` DTO mapping on
//! [`CloudSyncRuntime`].

use std::time::Duration;

use flowy_auth::{
    AuthClient, AuthError, ConsumptionDim as AuthConsumptionDim,
    CreditConsumptionStats, CreditLedgerPage, CreditUsageByType,
    CreditUsageTypeItem, DailyCheckinRecords, MAX_TURN_ID_LEN, ModelCallsPage,
    TurnCreditUsage, spendable_usage_items,
};
use flowy_studio::{
    AutoCheckinState, BillingMode, CheckinDayEntry, ConsumptionDim,
    ConsumptionPoint, ConsumptionSeries, CreditsViewState, LedgerEntry,
    LedgerSnapshot, ModelCallEntry, ModelCallsSnapshot, TurnCallEntry,
    TurnCreditsUsage, TurnUsageSyncItem, TurnUsageSyncPriority,
    TurnUsageSyncRequest, UsageBucketSummary, UsageByTypeSnapshot,
    UsageTypeSummary,
};
use gpui::Context;

use super::turn_usage_store::TurnUsageStore;
use super::{
    BOARD_PAGE_SIZE, BillingContext, BoardCreditsOutcome,
    CheckinRecordsOutcome, CloudSyncEvent, CloudSyncRuntime,
    InFlightTurnUsageMeta, QueuedTurnUsageJob, TurnUsageFetchOutcome,
    auto_checkin_allowed, billing_token, credits_state_from_balance,
    current_local_day_key, current_local_year_month,
};
use crate::app::runtime::background_worker;

/// Bounded concurrency for `/credits/usageByTurn` lookups (verified 4-way at
/// ~883ms wall time with zero rate-limit errors).
const MAX_CONCURRENT_TURN_USAGE_FETCHES: usize = 4;

/// Bounded one-shot delayed confirmation delay for aborted/errored turns whose
/// cloud charge can settle 3-5 seconds after socket teardown.
pub(super) const DELAYED_SETTLEMENT_RECHECK: Duration = Duration::from_secs(6);

impl CloudSyncRuntime {
    /// Refresh the account-scoped credit balance. Results are keyed by
    /// generation and credential so slow responses never bleed across sessions.
    pub(in crate::app) fn refresh_credits(
        &mut self,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        self.with_sync_events(|rt| {
            let (mode, mode_changed) = rt.sync_billing_mode_inner(ctx, cx);
            rt.refresh_credits_after_sync(&mode, mode_changed, ctx, cx);
        })
        .1
    }

    fn refresh_credits_after_sync(
        &mut self,
        mode: &BillingMode,
        mode_changed: bool,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) {
        tracing::debug!(
            target: "flowy.boot",
            stage = "CloudSyncRuntime::refresh_credits",
            ?mode,
            "enter"
        );
        let Some(token) = billing_token(ctx.session, ctx.active_llm) else {
            if *ctx.current_credits != CreditsViewState::Unavailable
                || (!mode_changed
                    && ctx.current_board_credits.balance
                        != CreditsViewState::Unavailable)
            {
                self.emit_or_collect(CloudSyncEvent::CreditsCleared, cx);
            }
            return;
        };
        let client = AuthClient::from_env();
        self.credits_generation = self.credits_generation.wrapping_add(1);
        let generation = self.credits_generation;
        let token_marker = token.clone();
        if matches!(
            ctx.current_credits,
            CreditsViewState::Unavailable | CreditsViewState::Error
        ) {
            self.emit_or_collect(CloudSyncEvent::CreditsLoading, cx);
        }
        self.credits_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-credits",
            move || client.credits_balance(&token),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |rt, result, cx| {
                if generation != rt.credits_generation() {
                    return;
                }
                rt.emit_or_collect(
                    CloudSyncEvent::CreditsFetched {
                        generation,
                        expected_token: token_marker,
                        balance: result.ok().map(credits_state_from_balance),
                    },
                    cx,
                );
                cx.notify();
            },
        ) {
            self.credits_task = Some(task);
        }
    }

    /// Triggers automatic daily check-in (`POST /credits/checkin`) for
    /// [`BillingMode::FlowyCloudJwt`] ONLY.
    pub(in crate::app) fn trigger_daily_checkin(
        &mut self,
        force_retry: bool,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        self.with_sync_events(|rt| {
            let (mode, mode_changed) = rt.sync_billing_mode_inner(ctx, cx);
            rt.trigger_daily_checkin_after_sync(
                force_retry,
                &mode,
                mode_changed,
                ctx,
                cx,
            );
        })
        .1
    }

    fn trigger_daily_checkin_after_sync(
        &mut self,
        force_retry: bool,
        mode: &BillingMode,
        mode_changed: bool,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) {
        let current_state = if mode_changed {
            &AutoCheckinState::Idle
        } else {
            &ctx.current_board_credits.checkin_state
        };
        if !auto_checkin_allowed(
            mode,
            current_state,
            self.checkin_completed_day(),
            current_local_day_key(),
            force_retry,
        ) {
            return;
        }
        let Some(token) = billing_token(ctx.session, ctx.active_llm) else {
            return;
        };
        self.checkin_generation = self.checkin_generation.wrapping_add(1);
        let generation = self.checkin_generation;
        let token_marker = token.clone();
        self.emit_or_collect(CloudSyncEvent::CheckinStarted, cx);
        let client = AuthClient::from_env();
        self.checkin_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-checkin",
            move || client.credits_checkin(&token),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |rt, result, cx| {
                if generation != rt.checkin_generation() {
                    return;
                }
                let (state, balance, granted_fresh) = match result {
                    Ok(res) => {
                        let fresh =
                            !res.already_checked_in && res.granted_points > 0;
                        (
                            AutoCheckinState::Completed {
                                credits_granted: res.granted_points,
                                checked_at: res.check_in_at,
                                already_checked: res.already_checked_in,
                            },
                            res.balance.map(credits_state_from_balance),
                            fresh,
                        )
                    }
                    Err(_) => (AutoCheckinState::Failed, None, false),
                };
                rt.emit_or_collect(
                    CloudSyncEvent::CheckinFinished {
                        generation,
                        expected_token: token_marker,
                        state,
                        balance,
                        granted_fresh,
                    },
                    cx,
                );
                cx.notify();
            },
        ) {
            self.checkin_task = Some(task);
        }
    }

    /// Refreshes Progress Board cloud billing datasets according to the honest
    /// 4-tier [`BillingMode`].
    pub(in crate::app) fn refresh_board_credits(
        &mut self,
        dim: ConsumptionDim,
        month: String,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        self.with_sync_events(|rt| {
            rt.board_credits_dim = dim;
            let (mode, mode_changed) = rt.sync_billing_mode_inner(ctx, cx);
            match mode {
                BillingMode::SignedOut
                | BillingMode::CustomThirdPartyKey { .. } => return,
                BillingMode::FlowyApiKey => {
                    // `flowy-` / `sk-` Flowy API key only authorizes `/credits/balance` (`authKey`).
                    rt.refresh_credits_after_sync(&mode, mode_changed, ctx, cx);
                    return;
                }
                BillingMode::FlowyCloudJwt => {}
            }
            let Some(token) = billing_token(ctx.session, ctx.active_llm) else {
                return;
            };
            rt.trigger_daily_checkin_after_sync(
                false,
                &mode,
                mode_changed,
                ctx,
                cx,
            );
            let month = if month.trim().is_empty() {
                current_local_year_month()
            } else {
                month.trim().to_owned()
            };
            rt.emit_or_collect(
                CloudSyncEvent::BoardCreditsLoading {
                    dim,
                    month: month.clone(),
                },
                cx,
            );

            rt.board_credits_generation =
                rt.board_credits_generation.wrapping_add(1);
            let generation = rt.board_credits_generation;
            let token_marker = token.clone();
            let month_req = month;
            let client = AuthClient::from_env();
            rt.board_credits_task = None;
            if let Some(task) = background_worker::spawn_one_shot(
                rt,
                cx,
                "flowy-board",
                move || {
                    fetch_board_credits_outcome(
                        &client, &token, dim, &month_req,
                    )
                },
                |_| BoardCreditsOutcome::default(),
                move |rt, outcome, cx| {
                    if generation != rt.board_credits_generation() {
                        return;
                    }
                    rt.emit_or_collect(
                        CloudSyncEvent::BoardCreditsFetched {
                            generation,
                            expected_token: token_marker,
                            dim,
                            outcome: Box::new(outcome),
                        },
                        cx,
                    );
                    cx.notify();
                },
            ) {
                rt.board_credits_task = Some(task);
            }
        })
        .1
    }

    /// Enqueues one or more tracked turns for bounded 4-way dual-priority
    /// `/credits/usageByTurn` reconciliation under [`BillingMode::FlowyCloudJwt`].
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
            let Some(_partition_key) = rt.active_turn_usage_partition.as_ref()
            else {
                return;
            };

            for mut item in req.items {
                let turn_id = item.turn_id.trim().to_owned();
                if turn_id.is_empty() || turn_id.len() > MAX_TURN_ID_LEN {
                    continue;
                }
                item.turn_id = turn_id.clone();

                // Already in flight: record follow-up settlement if the turn
                // finished while a provisional fetch was mid-flight.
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

        let outcome = match result {
            Err(_) => TurnUsageFetchOutcome::Failed,
            Ok(usage) if meta.started_while_active => {
                if meta.needs_settled_followup {
                    self.enqueue_turn_usage_job(
                        TurnUsageSyncPriority::Foreground,
                        QueuedTurnUsageJob {
                            item: TurnUsageSyncItem {
                                turn_id: turn_id.clone(),
                                is_active: false,
                                observed_llm_calls: meta.expected_min_calls,
                                is_aborted_or_errored: meta
                                    .is_aborted_or_errored,
                                force_refresh: true,
                            },
                            is_delayed_recheck: false,
                        },
                    );
                }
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
        self.pump_turn_usage_queue(cx);
        cx.notify();
    }

    fn schedule_delayed_turn_usage_recheck(
        &mut self,
        generation: u64,
        partition_key: String,
        item: TurnUsageSyncItem,
        cx: &mut Context<'_, Self>,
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

fn fetch_board_credits_outcome(
    client: &AuthClient,
    token: &str,
    dim: ConsumptionDim,
    month: &str,
) -> BoardCreditsOutcome {
    let auth_dim = match dim {
        ConsumptionDim::Day => AuthConsumptionDim::Day,
        ConsumptionDim::Week => AuthConsumptionDim::Week,
        ConsumptionDim::Month => AuthConsumptionDim::Month,
    };
    BoardCreditsOutcome {
        balance: client
            .credits_balance(token)
            .ok()
            .map(credits_state_from_balance),
        consumption: client
            .credits_consumption_stats(token, auth_dim, "", "")
            .ok()
            .map(|stats| map_consumption_stats(dim, stats)),
        usage_by_type: client
            .credits_usage_by_type(token, true)
            .ok()
            .map(map_usage_by_type),
        checkin_records: client
            .credits_checkin_records(token, month)
            .ok()
            .map(|records| map_checkin_records(records, month)),
        ledger: client
            .credits_ledger(token, 1, BOARD_PAGE_SIZE)
            .ok()
            .map(map_ledger_page),
        model_calls: client
            .model_calls(token, 1, BOARD_PAGE_SIZE)
            .ok()
            .map(map_model_calls_page),
    }
}

fn map_checkin_records(
    records: DailyCheckinRecords,
    fallback_month: &str,
) -> CheckinRecordsOutcome {
    CheckinRecordsOutcome {
        month: if records.month.is_empty() {
            fallback_month.to_owned()
        } else {
            records.month
        },
        total_check_in_days: records.total_check_in_days,
        entries: records
            .list
            .into_iter()
            .map(|i| CheckinDayEntry {
                date: i.date,
                day: i.day,
                day_key: i.day_key,
                check_in_at: i.check_in_at,
                granted_points: i.granted_points,
            })
            .collect(),
    }
}

fn map_consumption_stats(
    dim: ConsumptionDim,
    stats: CreditConsumptionStats,
) -> ConsumptionSeries {
    ConsumptionSeries {
        dim,
        start_time: stats.start_time,
        end_time: stats.end_time,
        total: stats.total,
        points: stats
            .list
            .into_iter()
            .map(|p| ConsumptionPoint {
                bucket: p.bucket,
                consumed: p.consumed,
            })
            .collect(),
    }
}

fn map_usage_type_item(item: CreditUsageTypeItem) -> UsageTypeSummary {
    UsageTypeSummary {
        kind: item.kind,
        title: item.title,
        title_en: item.title_en,
        title_ja: item.title_ja,
        total: item.total,
        used: item.used,
        remaining: item.remaining,
        buckets: item
            .buckets
            .into_iter()
            .map(|b| UsageBucketSummary {
                expire_at: b.expire_at,
                total: b.total,
                used: b.used,
                remaining: b.remaining,
                team_id: b.team_id,
                period_id: b.period_id,
                source_code: b.source_code,
                expired: b.expired,
                forfeited: b.forfeited,
            })
            .collect(),
    }
}

fn map_usage_by_type(usage: CreditUsageByType) -> UsageByTypeSnapshot {
    let p = spendable_usage_items(&usage.list);
    UsageByTypeSnapshot {
        server_time: usage.server_time,
        include_team_seat: usage.include_team_seat,
        balance: usage.balance,
        spendable: p.spendable.into_iter().map(map_usage_type_item).collect(),
        expired_audit: p
            .expired_audit
            .into_iter()
            .map(map_usage_type_item)
            .collect(),
        expired_bucket_count: p.expired_bucket_count,
        expired_used_total: p.expired_used_total,
        expired_forfeited_total: p.expired_forfeited_total,
    }
}

fn map_ledger_page(page: CreditLedgerPage) -> LedgerSnapshot {
    LedgerSnapshot {
        balance: page.balance,
        total: page.total,
        entries: page
            .list
            .into_iter()
            .map(|i| LedgerEntry {
                id: i.id,
                delta: i.delta,
                reason: i.reason,
                explanation: i.explanation,
                explanation_en: i.explanation_en,
                explanation_ja: i.explanation_ja,
                occurred_at: i.occurred_at,
                expire_at: i.expire_at,
            })
            .collect(),
    }
}

fn map_model_calls_page(page: ModelCallsPage) -> ModelCallsSnapshot {
    ModelCallsSnapshot {
        total: page.total,
        entries: page
            .list
            .into_iter()
            .map(|i| ModelCallEntry {
                chat_id: i.chat_id,
                model_name: i.model_name,
                channel_model_id: i.channel_model_id,
                prompt_tokens: i.prompt_tokens,
                completion_tokens: i.completion_tokens,
                cache_tokens: i.cache_tokens,
                credit_consumed: i.credit_consumed,
                created_at: i.created_at,
            })
            .collect(),
    }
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
    use super::*;
    use crate::app::runtime::cloud_sync::{
        CatalogRefreshInput, apply_board_credits_outcome, apply_remote_option,
        billing_token, billing_token_with_origin, detect_billing_mode,
        detect_billing_mode_with_origin, disconnected_config,
        prepare_board_credits_loading, resolve_credits_update,
        should_apply_billing_update,
    };
    use crate::session::Session;
    use flowy_studio::{BoardCreditsSnapshot, RemoteLoadState};
    use gpui::{AppContext, TestAppContext};

    fn session(token: &str) -> Session {
        Session {
            access_token: token.into(),
            email: "ada@example.com".into(),
            display_name: "Ada".into(),
            user_id: Some(7),
        }
    }

    fn apply_remote_result<T, U: Clone>(
        slot: &mut RemoteLoadState<U>,
        result: Result<T, AuthError>,
        map: impl FnOnce(T) -> U,
    ) {
        let mapped = result.ok().map(map);
        apply_remote_option(slot, mapped.as_ref());
    }

    #[test]
    fn detects_all_four_honest_billing_modes_and_scopes_tokens() {
        let flowy_disconnected = disconnected_config();

        // 1. SignedOut: no session, no key.
        assert_eq!(
            detect_billing_mode(None, Some(&flowy_disconnected)),
            BillingMode::SignedOut
        );
        assert_eq!(billing_token(None, Some(&flowy_disconnected)), None);

        // 2. FlowyCloudJwt: standard JWT session.
        let jwt = session("eyJhbGciOiJIUzI1NiJ9.payload.sig");
        assert_eq!(
            detect_billing_mode(Some(&jwt), Some(&flowy_disconnected)),
            BillingMode::FlowyCloudJwt
        );
        assert_eq!(
            billing_token(Some(&jwt), Some(&flowy_disconnected)).as_deref(),
            Some("eyJhbGciOiJIUzI1NiJ9.payload.sig")
        );

        // 3. FlowyApiKey: `flowy-` prefixed key either in session or in LLM config.
        let api_key_session = session("flowy-live-key-123");
        assert_eq!(
            detect_billing_mode(
                Some(&api_key_session),
                Some(&flowy_disconnected)
            ),
            BillingMode::FlowyApiKey
        );
        assert_eq!(
            billing_token(Some(&api_key_session), Some(&flowy_disconnected))
                .as_deref(),
            Some("flowy-live-key-123")
        );
        let llm_flowy_key = flowy_agent::LlmConfig {
            api_key: Some("flowy-env-key-456".into()),
            provider: "flowy".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode(None, Some(&llm_flowy_key)),
            BillingMode::FlowyApiKey
        );
        assert_eq!(
            billing_token(None, Some(&llm_flowy_key)).as_deref(),
            Some("flowy-env-key-456")
        );

        // 4. CustomThirdPartyKey: third-party / BYOK live provider never leaks its key to Flowy billing.
        let byok = flowy_agent::LlmConfig {
            api_key: Some("sk-third-party-secret".into()),
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4.1".into(),
            provider: "openai".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode(Some(&jwt), Some(&byok)),
            BillingMode::CustomThirdPartyKey {
                provider: "openai".into(),
            }
        );
        assert_eq!(billing_token(Some(&jwt), Some(&byok)), None);
        assert_eq!(
            detect_billing_mode(None, Some(&byok)),
            BillingMode::CustomThirdPartyKey {
                provider: "openai".into(),
            }
        );
    }

    #[test]
    fn staleness_guard_blocks_stale_generation_signout_and_account_switch() {
        assert!(should_apply_billing_update(
            4,
            4,
            "jwt-account-a",
            Some("jwt-account-a")
        ));
        // Stale generation from older request.
        assert!(!should_apply_billing_update(
            3,
            4,
            "jwt-account-a",
            Some("jwt-account-a")
        ));
        // Signed out before response returned.
        assert!(!should_apply_billing_update(4, 4, "jwt-account-a", None));
        // Account switched to B before A's response returned.
        assert!(!should_apply_billing_update(
            4,
            4,
            "jwt-account-a",
            Some("jwt-account-b")
        ));
    }

    #[test]
    fn auto_checkin_gate_is_single_flight_and_restricted_to_flowy_jwt() {
        let today = (2026, 12, 2);
        let yesterday = (2026, 12, 1);
        let idle = AutoCheckinState::Idle;
        let in_flight = AutoCheckinState::InFlight;
        let failed = AutoCheckinState::Failed;
        let completed = AutoCheckinState::Completed {
            credits_granted: 200,
            checked_at: None,
            already_checked: false,
        };

        assert!(auto_checkin_allowed(
            &BillingMode::FlowyCloudJwt,
            &idle,
            None,
            today,
            false
        ));
        assert!(!auto_checkin_allowed(
            &BillingMode::FlowyCloudJwt,
            &in_flight,
            None,
            today,
            true
        ));
        assert!(!auto_checkin_allowed(
            &BillingMode::FlowyCloudJwt,
            &completed,
            Some(today),
            today,
            false
        ));
        // Next calendar day allows fresh auto check-in.
        assert!(auto_checkin_allowed(
            &BillingMode::FlowyCloudJwt,
            &completed,
            Some(yesterday),
            today,
            false
        ));
        // Failed check-in allows retry.
        assert!(auto_checkin_allowed(
            &BillingMode::FlowyCloudJwt,
            &failed,
            None,
            today,
            true
        ));
        // Non-JWT tiers are strictly blocked even on forced retry.
        for mode in [
            BillingMode::FlowyApiKey,
            BillingMode::CustomThirdPartyKey {
                provider: "anthropic".into(),
            },
            BillingMode::SignedOut,
        ] {
            assert!(!auto_checkin_allowed(&mode, &idle, None, today, true));
        }
    }

    #[test]
    fn remote_error_never_fabricates_zero_or_overwrites_confirmed_data() {
        let mut slot: RemoteLoadState<i64> = RemoteLoadState::Loading;
        apply_remote_result(
            &mut slot,
            Err::<i64, _>(AuthError::Transport),
            |v| v,
        );
        assert_eq!(slot, RemoteLoadState::Error);

        apply_remote_result(&mut slot, Ok(512), |v| v);
        assert_eq!(slot, RemoteLoadState::Ready(512));

        // Subsequent transient failure preserves confirmed data instead of wiping or zeroing.
        apply_remote_result(
            &mut slot,
            Err::<i64, _>(AuthError::AuthRequired),
            |v| v,
        );
        assert_eq!(slot, RemoteLoadState::Ready(512));

        // Negative balance clamps cleanly while remaining distinct from Unavailable/Error.
        assert_eq!(
            credits_state_from_balance(-5),
            CreditsViewState::Ready {
                total: 0,
                free: None,
                daily: None,
            }
        );
    }

    #[test]
    fn detects_flowy_sk_and_env_api_keys_without_leaking_third_party_keys() {
        let flowy_disconnected = disconnected_config();
        let jwt = session("eyJhbGciOiJIUzI1NiJ9.payload.sig");

        // 1. Session carrying a `sk-` FlowyClaw user API key -> FlowyApiKey.
        let sk_session = session("sk-flowy-user-session-001");
        assert_eq!(
            detect_billing_mode_with_origin(
                Some(&sk_session),
                Some(&flowy_disconnected),
                None,
            ),
            BillingMode::FlowyApiKey
        );
        assert_eq!(
            billing_token_with_origin(
                Some(&sk_session),
                Some(&flowy_disconnected),
                None,
            )
            .as_deref(),
            Some("sk-flowy-user-session-001")
        );

        // 2. `LlmConfig::from_env()` defaults `provider = "openai"` with Flowy base_url.
        //    Both `flowy-` and `sk-` keys pointing at a trusted Flowy origin classify as FlowyApiKey.
        let env_flowy_prefix = flowy_agent::LlmConfig {
            api_key: Some("flowy-env-token-99".into()),
            base_url: "https://test.flowyaipc.cn/claw/v1".into(),
            model: "flowy/gml-5.1".into(),
            provider: "openai".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode_with_origin(
                None,
                Some(&env_flowy_prefix),
                None
            ),
            BillingMode::FlowyApiKey
        );
        assert_eq!(
            billing_token_with_origin(None, Some(&env_flowy_prefix), None)
                .as_deref(),
            Some("flowy-env-token-99")
        );

        let env_sk_prefix = flowy_agent::LlmConfig {
            api_key: Some("sk-flowy-env-key-88".into()),
            base_url: "https://test.flowyaipc.cn/claw/v1".into(),
            model: "flowy/gml-5.1".into(),
            provider: "openai".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode_with_origin(None, Some(&env_sk_prefix), None),
            BillingMode::FlowyApiKey
        );
        assert_eq!(
            billing_token_with_origin(None, Some(&env_sk_prefix), None)
                .as_deref(),
            Some("sk-flowy-env-key-88")
        );

        // 3. Configured Flowy proxy base URL also authorizes `sk-` Flowy keys on that origin+prefix.
        let custom_proxy = flowy_agent::LlmConfig {
            api_key: Some("sk-proxy-flowy-77".into()),
            base_url: "https://proxy.example.internal/claw/v1".into(),
            model: "flowy/gml-5.1".into(),
            provider: "openai".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode_with_origin(
                None,
                Some(&custom_proxy),
                Some("https://proxy.example.internal/claw"),
            ),
            BillingMode::FlowyApiKey
        );
        assert_eq!(
            billing_token_with_origin(
                None,
                Some(&custom_proxy),
                Some("https://proxy.example.internal/claw"),
            )
            .as_deref(),
            Some("sk-proxy-flowy-77")
        );

        // 4. Hostile: third-party `sk-` on untrusted origin stays CustomThirdPartyKey with None token,
        //    even when a JWT session is present.
        let third_party_sk = flowy_agent::LlmConfig {
            api_key: Some("sk-openai-secret".into()),
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4.1".into(),
            provider: "openai".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode_with_origin(
                Some(&jwt),
                Some(&third_party_sk),
                Some("https://proxy.example.internal/claw"),
            ),
            BillingMode::CustomThirdPartyKey {
                provider: "openai".into(),
            }
        );
        assert_eq!(
            billing_token_with_origin(
                Some(&jwt),
                Some(&third_party_sk),
                Some("https://proxy.example.internal/claw"),
            ),
            None
        );

        // 5. Hostile: spoofed `provider = "flowy"` + `sk-` targeting an untrusted origin is rejected.
        let hostile_flowy_provider = flowy_agent::LlmConfig {
            api_key: Some("sk-spoofed-third-party".into()),
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4.1".into(),
            provider: "flowy".into(),
            ..Default::default()
        };
        assert_eq!(
            detect_billing_mode_with_origin(
                None,
                Some(&hostile_flowy_provider),
                None,
            ),
            BillingMode::SignedOut
        );
        assert_eq!(
            billing_token_with_origin(
                None,
                Some(&hostile_flowy_provider),
                None
            ),
            None
        );
    }

    #[test]
    fn board_credits_preemption_and_balance_fallback_never_strand_loading() {
        let mut snap = BoardCreditsSnapshot::default();
        snap.reset_for_mode(BillingMode::FlowyCloudJwt);
        let ready_month = ConsumptionSeries {
            dim: ConsumptionDim::Month,
            start_time: Some("2026-01".into()),
            end_time: Some("2026-12".into()),
            total: 420,
            points: Vec::new(),
        };
        snap.consumption_month = RemoteLoadState::Ready(ready_month.clone());

        // Start a Day fetch -> consumption_day enters Loading.
        prepare_board_credits_loading(
            &mut snap,
            ConsumptionDim::Day,
            "2026-12",
        );
        assert_eq!(snap.consumption_day, RemoteLoadState::Loading);
        assert_eq!(snap.consumption_week, RemoteLoadState::Idle);
        assert_eq!(
            snap.consumption_month,
            RemoteLoadState::Ready(ready_month.clone())
        );

        // Preempt with a Week fetch before Day returns -> Day resets to Idle (never stranded Loading),
        // Week enters Loading, and confirmed Ready Month stays intact.
        prepare_board_credits_loading(
            &mut snap,
            ConsumptionDim::Week,
            "2026-12",
        );
        assert_eq!(snap.consumption_day, RemoteLoadState::Idle);
        assert_eq!(snap.consumption_week, RemoteLoadState::Loading);
        assert_eq!(snap.consumption_month, RemoteLoadState::Ready(ready_month));

        // Balance Err(_) while panel.credits is already Ready copies Ready into board_credits.balance.
        let mut panel_credits = CreditsViewState::Ready {
            total: 880,
            free: None,
            daily: None,
        };
        snap.balance = CreditsViewState::Loading;
        let failed_outcome = BoardCreditsOutcome::default();
        apply_board_credits_outcome(
            &mut panel_credits,
            &mut snap,
            ConsumptionDim::Week,
            &failed_outcome,
        );
        assert_eq!(
            snap.balance,
            CreditsViewState::Ready {
                total: 880,
                free: None,
                daily: None,
            }
        );
        assert_eq!(snap.consumption_week, RemoteLoadState::Error);

        // Balance Err(_) when neither slot is confirmed Ready transitions both to Error (no fake 0).
        let mut unconfirmed_credits = CreditsViewState::Loading;
        let mut fresh_snap = BoardCreditsSnapshot::default();
        fresh_snap.reset_for_mode(BillingMode::FlowyCloudJwt);
        fresh_snap.balance = CreditsViewState::Loading;
        apply_board_credits_outcome(
            &mut unconfirmed_credits,
            &mut fresh_snap,
            ConsumptionDim::Day,
            &BoardCreditsOutcome::default(),
        );
        assert_eq!(unconfirmed_credits, CreditsViewState::Error);
        assert_eq!(fresh_snap.balance, CreditsViewState::Error);
    }

    #[gpui::test]
    fn cloud_sync_workers_unblock_loading_states_on_thread_spawn_failure(
        cx: &mut TestAppContext,
    ) {
        let store_root = std::env::temp_dir().join(format!(
            "flowy-cloud-sync-spawn-fail-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let runtime = cx.new(|_| CloudSyncRuntime::new(store_root.clone()));
        let jwt = session("eyJhbGciOiJIUzI1NiJ9.payload.sig");
        let llm = disconnected_config();
        let mut panel_credits = CreditsViewState::Unavailable;
        let mut board_credits = BoardCreditsSnapshot::default();

        let apply_events = |events: Vec<CloudSyncEvent>,
                            panel_credits: &mut CreditsViewState,
                            board_credits: &mut BoardCreditsSnapshot|
         -> (bool, Option<&'static str>) {
            let mut catalog_loading = false;
            let mut notice = None;
            for event in events {
                match event {
                    CloudSyncEvent::CatalogRefreshStarted { .. } => {
                        catalog_loading = true;
                    }
                    CloudSyncEvent::CatalogRefreshFailed {
                        notice: key,
                        ..
                    } => {
                        catalog_loading = false;
                        notice = Some(key);
                    }
                    CloudSyncEvent::BillingModeSynced {
                        mode,
                        mode_changed,
                        clear_credits,
                    } => {
                        if mode_changed {
                            board_credits.reset_for_mode(mode);
                        }
                        if clear_credits {
                            *panel_credits = CreditsViewState::Unavailable;
                        }
                    }
                    CloudSyncEvent::CreditsLoading => {
                        *panel_credits = CreditsViewState::Loading;
                        board_credits.balance = CreditsViewState::Loading;
                    }
                    CloudSyncEvent::CreditsFetched { balance, .. } => {
                        if let Some(next) =
                            resolve_credits_update(panel_credits, balance)
                        {
                            *panel_credits = next.clone();
                            board_credits.balance = next;
                        }
                    }
                    CloudSyncEvent::CheckinStarted => {
                        board_credits.checkin_state =
                            AutoCheckinState::InFlight;
                    }
                    CloudSyncEvent::CheckinFinished { state, .. } => {
                        board_credits.checkin_state = state;
                    }
                    CloudSyncEvent::BoardCreditsLoading { dim, month } => {
                        prepare_board_credits_loading(
                            board_credits,
                            dim,
                            &month,
                        );
                    }
                    CloudSyncEvent::BoardCreditsFetched {
                        dim,
                        outcome,
                        ..
                    } => {
                        apply_board_credits_outcome(
                            panel_credits,
                            board_credits,
                            dim,
                            &outcome,
                        );
                    }
                    CloudSyncEvent::TurnUsageHydrated { entries, .. } => {
                        board_credits.turn_usage_mut().hydrate_settled(entries);
                    }
                    CloudSyncEvent::TurnUsageLoading { turn_id } => {
                        board_credits.turn_usage_mut().mark_loading(turn_id);
                    }
                    CloudSyncEvent::TurnUsageFetched {
                        turn_id,
                        outcome,
                        ..
                    } => match outcome {
                        TurnUsageFetchOutcome::Provisional(usage) => {
                            board_credits
                                .turn_usage_mut()
                                .apply_provisional(usage);
                        }
                        TurnUsageFetchOutcome::Settled(usage) => {
                            board_credits.turn_usage_mut().apply_settled(usage);
                        }
                        TurnUsageFetchOutcome::Failed => {
                            board_credits.turn_usage_mut().mark_failed(turn_id);
                        }
                    },
                    _ => {}
                }
            }
            (catalog_loading, notice)
        };

        runtime.update(cx, |rt, cx| {
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &board_credits,
            };
            let (mode, events) = rt.sync_billing_mode(&bctx, cx);
            assert_eq!(mode, BillingMode::FlowyCloudJwt);
            apply_events(events, &mut panel_credits, &mut board_credits);

            // 1. refresh_models
            let events = {
                let _guard = background_worker::fail_next_thread_spawn();
                rt.refresh_models(
                    &CatalogRefreshInput {
                        session: Some(&jwt),
                        agent_busy: false,
                        was_cloud_ready: false,
                        current_model_account: "",
                    },
                    cx,
                )
            };
            let (studio_catalog_loading, notice) =
                apply_events(events, &mut panel_credits, &mut board_credits);
            assert!(!rt.catalog_loading());
            assert!(!studio_catalog_loading);
            assert!(!rt.has_catalog_task());
            assert_eq!(notice, Some("auth.unknown"));

            // 2. refresh_credits
            let events = {
                let _guard = background_worker::fail_next_thread_spawn();
                let bctx = BillingContext {
                    session: Some(&jwt),
                    active_llm: Some(&llm),
                    current_credits: &panel_credits,
                    current_board_credits: &board_credits,
                };
                rt.refresh_credits(&bctx, cx)
            };
            apply_events(events, &mut panel_credits, &mut board_credits);
            assert_eq!(panel_credits, CreditsViewState::Error);
            assert_eq!(board_credits.balance, CreditsViewState::Error);
            assert!(!rt.has_credits_task());

            // 3. trigger_daily_checkin
            let events = {
                let _guard = background_worker::fail_next_thread_spawn();
                let bctx = BillingContext {
                    session: Some(&jwt),
                    active_llm: Some(&llm),
                    current_credits: &panel_credits,
                    current_board_credits: &board_credits,
                };
                rt.trigger_daily_checkin(false, &bctx, cx)
            };
            apply_events(events, &mut panel_credits, &mut board_credits);
            assert_eq!(board_credits.checkin_state, AutoCheckinState::Failed);
            assert!(!rt.has_checkin_task());

            // 4. refresh_board_credits (mark today's check-in completed so only
            //    the board fetch worker runs and consumes the spawn failure)
            rt.set_checkin_completed_day(Some(current_local_day_key()));
            board_credits.checkin_state = AutoCheckinState::Completed {
                credits_granted: 0,
                checked_at: None,
                already_checked: true,
            };
            let events = {
                let _guard = background_worker::fail_next_thread_spawn();
                let bctx = BillingContext {
                    session: Some(&jwt),
                    active_llm: Some(&llm),
                    current_credits: &panel_credits,
                    current_board_credits: &board_credits,
                };
                rt.refresh_board_credits(
                    ConsumptionDim::Day,
                    "2026-12".into(),
                    &bctx,
                    cx,
                )
            };
            apply_events(events, &mut panel_credits, &mut board_credits);
            assert_eq!(board_credits.consumption_day, RemoteLoadState::Error);
            assert!(!rt.has_board_credits_task());

            // 5. sync_turn_usage
            let events = {
                let _guard = background_worker::fail_next_thread_spawn();
                let bctx = BillingContext {
                    session: Some(&jwt),
                    active_llm: Some(&llm),
                    current_credits: &panel_credits,
                    current_board_credits: &board_credits,
                };
                rt.sync_turn_usage(
                    TurnUsageSyncRequest {
                        priority: TurnUsageSyncPriority::Foreground,
                        retry_failed: true,
                        items: vec![TurnUsageSyncItem {
                            turn_id: "turn-spawn-fail".into(),
                            is_active: false,
                            observed_llm_calls: 1,
                            is_aborted_or_errored: false,
                            force_refresh: true,
                        }],
                    },
                    &bctx,
                    cx,
                )
            };
            apply_events(events, &mut panel_credits, &mut board_credits);
            assert!(!board_credits.turn_usage.is_loading("turn-spawn-fail"));
            assert!(board_credits.turn_usage.is_failed("turn-spawn-fail"));
            assert!(!rt.has_turn_usage_task("turn-spawn-fail"));
        });
        let _ = std::fs::remove_dir_all(store_root);
    }

    #[gpui::test]
    fn turn_usage_scheduler_enforces_4_way_priority_upgrades_provisional_rechecks_aborted_once_and_persists_cold_reload(
        cx: &mut TestAppContext,
    ) {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        let store_root = std::env::temp_dir().join(format!(
            "flowy-turn-usage-sched-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&store_root);
        let jwt = session("eyJhbGciOiJIUzI1NiJ9.payload.sig");
        let llm = disconnected_config();

        // Shared call tracker across all background worker threads.
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let call_order = Arc::new(Mutex::new(Vec::<String>::new()));
        let per_turn_calls = Arc::new(Mutex::new(std::collections::HashMap::<
            String,
            usize,
        >::new()));

        let fetcher: super::super::TurnUsageTestFetcher = {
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
                    let c = counts.entry(turn_id.to_owned()).or_insert(0);
                    *c += 1;
                    *c
                };
                // Brief work window so concurrency slots overlap deterministically.
                std::thread::sleep(Duration::from_millis(25));
                in_flight.fetch_sub(1, Ordering::SeqCst);

                let (calls, credits) = match (turn_id, attempt) {
                    // Aborted turn settles with 0 on first call, then +10 on delayed recheck.
                    ("t-abort-delayed", 1) => (0, 0),
                    ("t-abort-delayed", _) => (1, 10),
                    // Permanently unbilled aborted turn stays 0 on both calls -> never loops, never persists.
                    ("t-abort-zero", _) => (0, 0),
                    // Mid-flight turn returns 5 calls/110 first, then 7 calls/180 once settled.
                    ("t-active-race", 1) => (5, 110),
                    ("t-active-race", _) => (7, 180),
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
                        turn_id,
                        outcome,
                        ..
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
            })
        });

        let apply_sync = |events: Vec<CloudSyncEvent>| {
            let mut snap = applied
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for event in events {
                match event {
                    CloudSyncEvent::BillingModeSynced {
                        mode,
                        mode_changed: true,
                        ..
                    } => snap.reset_for_mode(mode),
                    CloudSyncEvent::TurnUsageHydrated { entries, .. } => {
                        snap.turn_usage_mut().hydrate_settled(entries);
                    }
                    CloudSyncEvent::TurnUsageLoading { turn_id } => {
                        snap.turn_usage_mut().mark_loading(turn_id);
                    }
                    CloudSyncEvent::TurnUsageFetched {
                        turn_id,
                        outcome,
                        ..
                    } => match outcome {
                        TurnUsageFetchOutcome::Provisional(u) => {
                            snap.turn_usage_mut().apply_provisional(u);
                        }
                        TurnUsageFetchOutcome::Settled(u) => {
                            snap.turn_usage_mut().apply_settled(u);
                        }
                        TurnUsageFetchOutcome::Failed => {
                            snap.turn_usage_mut().mark_failed(turn_id);
                        }
                    },
                    _ => {}
                }
            }
        };

        // 1. Enqueue 6 Background turns, then immediately enqueue Foreground turns
        //    (including active race turn + 2 aborted turns).
        let panel_credits = CreditsViewState::Unavailable;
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
            // Simulate `t-active-race` finishing while its active fetch is queued/in-flight.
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

        // Drain all real background worker threads + simulated GPUI timers.
        for _ in 0..80 {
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

        // Verify concurrency never exceeded 4.
        assert!(
            max_in_flight.load(Ordering::SeqCst) <= 4,
            "concurrency exceeded 4: {}",
            max_in_flight.load(Ordering::SeqCst)
        );
        // Verify Foreground preempted queued Background `bg-4`/`bg-5`.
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

        // Verify final states:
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
            "aborted 0-call turn must perform exactly 1 delayed recheck (2 total calls), never loop"
        );

        // 2. Cold restart with a brand-new CloudSyncRuntime on the SAME `store_root`:
        //    hydrates all Settled(call_count > 0) turns, skips `t-abort-zero` (0 calls never persisted),
        //    and issues 0 cloud RPCs for hydrated turns!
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
        for event in cold_events {
            match event {
                CloudSyncEvent::BillingModeSynced {
                    mode,
                    mode_changed: true,
                    ..
                } => cold_board.reset_for_mode(mode),
                CloudSyncEvent::TurnUsageHydrated { entries, .. } => {
                    cold_board.turn_usage_mut().hydrate_settled(entries);
                }
                _ => {}
            }
        }
        // Reverse-assert non-empty cold hydration!
        assert!(
            cold_board.turn_usage.is_settled("t-active-race"),
            "cold restart must hydrate persisted settled t-active-race"
        );
        assert!(
            cold_board.turn_usage.is_settled("t-abort-delayed"),
            "cold restart must hydrate persisted delayed-settled t-abort-delayed"
        );
        assert!(
            !cold_board.turn_usage.is_settled("t-abort-zero"),
            "call_count == 0 turn must NEVER be persisted to disk"
        );
        // Requesting already-persisted turns fires ZERO cloud RPCs.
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
