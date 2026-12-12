//! Cloud balance, daily check-in, Progress Board dataset fetches, and
//! `flowy_auth` -> `flowy_studio` DTO mapping on [`CloudSyncRuntime`].

use flowy_auth::{
    AuthClient, AuthError, ConsumptionDim as AuthConsumptionDim,
    CreditConsumptionStats, CreditLedgerPage, CreditUsageByType,
    CreditUsageTypeItem, DailyCheckinRecords, ModelCallsPage,
    spendable_usage_items,
};
use flowy_studio::{
    AutoCheckinState, BillingMode, CheckinDayEntry, ConsumptionDim,
    ConsumptionPoint, ConsumptionSeries, CreditsViewState, LedgerEntry,
    LedgerSnapshot, ModelCallEntry, ModelCallsSnapshot, UsageBucketSummary,
    UsageByTypeSnapshot, UsageTypeSummary,
};
use gpui::Context;

use super::{
    BOARD_PAGE_SIZE, BillingContext, BoardCreditsOutcome,
    CheckinRecordsOutcome, CloudSyncEvent, CloudSyncRuntime,
    auto_checkin_allowed, billing_token, credits_state_from_balance,
    current_local_day_key, current_local_year_month,
};
use crate::app::runtime::background_worker;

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
        let client = self.auth_client();
        let is_cloud_jwt = matches!(mode, BillingMode::FlowyCloudJwt);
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
                let auth_required = is_cloud_jwt
                    && matches!(result, Err(AuthError::AuthRequired));
                rt.emit_or_collect(
                    CloudSyncEvent::CreditsFetched {
                        generation,
                        expected_token: token_marker.clone(),
                        balance: result.ok().map(credits_state_from_balance),
                    },
                    cx,
                );
                if auth_required {
                    rt.emit_or_collect(
                        CloudSyncEvent::AuthRequired {
                            generation: rt.catalog_generation(),
                            expected_token: token_marker,
                        },
                        cx,
                    );
                }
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
        let client = self.auth_client();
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
                let auth_required =
                    matches!(result, Err(AuthError::AuthRequired));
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
                        expected_token: token_marker.clone(),
                        state,
                        balance,
                        granted_fresh,
                    },
                    cx,
                );
                if auth_required {
                    rt.emit_or_collect(
                        CloudSyncEvent::AuthRequired {
                            generation: rt.catalog_generation(),
                            expected_token: token_marker,
                        },
                        cx,
                    );
                }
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
            let client = rt.auth_client();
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
                |_| BoardCreditsFetchResult::default(),
                move |rt, result, cx| {
                    if generation != rt.board_credits_generation() {
                        return;
                    }
                    rt.emit_or_collect(
                        CloudSyncEvent::BoardCreditsFetched {
                            generation,
                            expected_token: token_marker.clone(),
                            dim,
                            outcome: Box::new(result.outcome),
                        },
                        cx,
                    );
                    if result.auth_required {
                        rt.emit_or_collect(
                            CloudSyncEvent::AuthRequired {
                                generation: rt.catalog_generation(),
                                expected_token: token_marker,
                            },
                            cx,
                        );
                    }
                    cx.notify();
                },
            ) {
                rt.board_credits_task = Some(task);
            }
        })
        .1
    }
}

#[derive(Default)]
struct BoardCreditsFetchResult {
    outcome: BoardCreditsOutcome,
    auth_required: bool,
}

fn map_board_step<T, U>(
    result: Result<T, AuthError>,
    map: impl FnOnce(T) -> U,
) -> Result<Option<U>, ()> {
    match result {
        Ok(value) => Ok(Some(map(value))),
        Err(AuthError::AuthRequired) => Err(()),
        Err(_) => Ok(None),
    }
}

fn fetch_board_credits_outcome(
    client: &AuthClient,
    token: &str,
    dim: ConsumptionDim,
    month: &str,
) -> BoardCreditsFetchResult {
    let auth_dim = match dim {
        ConsumptionDim::Day => AuthConsumptionDim::Day,
        ConsumptionDim::Week => AuthConsumptionDim::Week,
        ConsumptionDim::Month => AuthConsumptionDim::Month,
    };
    let mut outcome = BoardCreditsOutcome::default();
    let mut fetch = || -> Result<(), ()> {
        outcome.balance = map_board_step(
            client.credits_balance(token),
            credits_state_from_balance,
        )?;
        outcome.consumption = map_board_step(
            client.credits_consumption_stats(token, auth_dim, "", ""),
            |stats| map_consumption_stats(dim, stats),
        )?;
        outcome.usage_by_type = map_board_step(
            client.credits_usage_by_type(token, true),
            map_usage_by_type,
        )?;
        outcome.checkin_records = map_board_step(
            client.credits_checkin_records(token, month),
            |records| map_checkin_records(records, month),
        )?;
        outcome.ledger = map_board_step(
            client.credits_ledger(token, 1, BOARD_PAGE_SIZE),
            map_ledger_page,
        )?;
        outcome.model_calls = map_board_step(
            client.model_calls(token, 1, BOARD_PAGE_SIZE),
            map_model_calls_page,
        )?;
        Ok(())
    };
    let auth_required = fetch().is_err();
    BoardCreditsFetchResult {
        outcome,
        auth_required,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::runtime::cloud_sync::{
        CatalogRefreshInput, TurnUsageFetchOutcome,
        apply_board_credits_outcome, apply_remote_option, billing_token,
        billing_token_with_origin, detect_billing_mode,
        detect_billing_mode_with_origin, disconnected_config,
        prepare_board_credits_loading, resolve_credits_update,
        should_apply_billing_update,
    };
    use crate::session::Session;
    use flowy_studio::{
        BoardCreditsSnapshot, RemoteLoadState, TurnUsageSyncItem,
        TurnUsageSyncPriority, TurnUsageSyncRequest,
    };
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
                        ..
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
                        board_credits
                            .turn_usage_mut()
                            .hydrate_settled(entries.iter().cloned());
                    }
                    CloudSyncEvent::TurnUsageLoading { turn_id, .. } => {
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
            let _day_pin =
                super::super::pin_local_day_key_for_test((2026, 12, 12));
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

    struct MockBillingServer {
        addr: std::net::SocketAddr,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockBillingServer {
        fn start(
            responder: impl Fn(usize) -> (&'static str, &'static str)
            + Send
            + 'static,
        ) -> Self {
            use std::io::{Read, Write};
            use std::sync::Arc;
            use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

            let listener =
                std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            let addr = listener.local_addr().expect("local addr");
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let hits_c = Arc::clone(&hits);
            let stop_c = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    if stop_c.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = stream.set_read_timeout(Some(
                        std::time::Duration::from_secs(15),
                    ));
                    let mut buf = [0_u8; 4096];
                    let mut read_len = 0_usize;
                    while read_len < buf.len() {
                        match stream.read(&mut buf[read_len..]) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                read_len += n;
                                if buf[..read_len]
                                    .windows(4)
                                    .any(|w| w == b"\r\n\r\n")
                                {
                                    break;
                                }
                            }
                        }
                    }
                    let idx = hits_c.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = responder(idx);
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                addr,
                hits,
                stop,
                handle: Some(handle),
            }
        }

        fn client(&self) -> AuthClient {
            AuthClient::new(flowy_auth::Config {
                base_url: format!("http://{}", self.addr),
                ..flowy_auth::Config::default()
            })
        }

        fn hits(&self) -> usize {
            self.hits.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn reset_hits(&self) {
            self.hits.store(0, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Drop for MockBillingServer {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            let _ = std::net::TcpStream::connect(self.addr);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    #[test]
    fn board_credits_short_circuits_on_first_401_and_preserves_non_auth_degradation()
     {
        // 1. Immediate 401 on step 1 short-circuits remaining 5 HTTP calls.
        let server_401 = MockBillingServer::start(|_| {
            ("401 Unauthorized", r#"{"code":401,"msg":"expired"}"#)
        });
        let res = fetch_board_credits_outcome(
            &server_401.client(),
            "jwt-expired",
            ConsumptionDim::Day,
            "2026-12",
        );
        assert!(res.auth_required);
        assert_eq!(res.outcome, BoardCreditsOutcome::default());
        assert_eq!(
            server_401.hits(),
            1,
            "board credits fetch must stop immediately on first 401"
        );

        // 2. Step 1 succeeds, step 2 returns non-auth 500 (graceful degradation),
        //    step 3 returns 401 -> stops at 3 requests while keeping balance.
        let server_mixed = MockBillingServer::start(|idx| match idx {
            0 => (
                "200 OK",
                r#"{"code":200,"msg":"ok","data":{"balance":320}}"#,
            ),
            1 => ("500 Internal Server Error", r#"{"code":500,"msg":"boom"}"#),
            _ => ("401 Unauthorized", r#"{"code":401,"msg":"expired"}"#),
        });
        let mixed = fetch_board_credits_outcome(
            &server_mixed.client(),
            "jwt-mid-expire",
            ConsumptionDim::Day,
            "2026-12",
        );
        assert!(mixed.auth_required);
        assert_eq!(server_mixed.hits(), 3);
        assert_eq!(
            mixed.outcome.balance,
            Some(CreditsViewState::Ready {
                total: 320,
                free: None,
                daily: None,
            })
        );
        assert_eq!(mixed.outcome.consumption, None);
    }

    #[gpui::test]
    fn billing_401_emits_auth_required_only_for_flowy_cloud_jwt_not_api_key(
        cx: &mut TestAppContext,
    ) {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let server = MockBillingServer::start(|_| {
            ("401 Unauthorized", r#"{"code":401,"msg":"expired"}"#)
        });
        let store_root = crate::app::test_support::test_root("billing-401");
        let runtime = cx.new(|_| {
            let mut rt = CloudSyncRuntime::new(store_root.clone());
            rt.set_auth_client(server.client());
            rt
        });
        let events: Arc<Mutex<Vec<CloudSyncEvent>>> =
            Arc::new(Mutex::new(Vec::new()));
        let events_sub = Arc::clone(&events);
        let _sub = cx.update(|cx| {
            cx.subscribe(&runtime, move |_rt, ev: &CloudSyncEvent, _cx| {
                events_sub
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(ev.clone());
            })
        });

        let llm = disconnected_config();
        let jwt = session("eyJhbGciOiJIUzI1NiJ9.payload.sig");
        let panel_credits = CreditsViewState::Unavailable;
        let board_credits = BoardCreditsSnapshot::default();

        // 1. FlowyCloudJwt: refresh_credits 401 -> CreditsFetched + AuthRequired.
        let catalog_gen = runtime.update(cx, |rt, cx| {
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &board_credits,
            };
            let _ = rt.refresh_credits(&bctx, cx);
            rt.catalog_generation()
        });
        crate::app::test_support::wait_for_background_worker(
            cx,
            Duration::from_secs(5),
            "jwt refresh_credits 401",
            || {
                events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|e| matches!(e, CloudSyncEvent::AuthRequired { .. }))
            },
        );
        {
            let mut seen = events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(seen.iter().any(|e| matches!(
                e,
                CloudSyncEvent::CreditsFetched { balance: None, .. }
            )));
            assert!(seen.iter().any(|e| matches!(
                e,
                CloudSyncEvent::AuthRequired {
                    generation,
                    expected_token,
                } if *generation == catalog_gen && expected_token == &jwt.access_token
            )));
            seen.clear();
        }

        // 2. FlowyCloudJwt: trigger_daily_checkin 401 -> CheckinFinished + AuthRequired.
        runtime.update(cx, |rt, cx| {
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &board_credits,
            };
            let _ = rt.trigger_daily_checkin(false, &bctx, cx);
        });
        crate::app::test_support::wait_for_background_worker(
            cx,
            Duration::from_secs(5),
            "jwt trigger_daily_checkin 401",
            || {
                events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|e| matches!(e, CloudSyncEvent::AuthRequired { .. }))
            },
        );
        {
            let mut seen = events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(seen.iter().any(|e| matches!(
                e,
                CloudSyncEvent::CheckinFinished {
                    state: AutoCheckinState::Failed,
                    ..
                }
            )));
            assert!(seen.iter().any(|e| matches!(
                e,
                CloudSyncEvent::AuthRequired {
                    generation,
                    expected_token,
                } if *generation == catalog_gen && expected_token == &jwt.access_token
            )));
            seen.clear();
        }

        // 3. FlowyCloudJwt: refresh_board_credits 401 -> short-circuits at 1 hit + AuthRequired.
        let mut completed_board = board_credits.clone();
        completed_board.reset_for_mode(BillingMode::FlowyCloudJwt);
        completed_board.checkin_state = AutoCheckinState::Completed {
            credits_granted: 0,
            checked_at: None,
            already_checked: true,
        };
        server.reset_hits();
        let _day_pin = super::super::pin_local_day_key_for_test((2026, 12, 12));
        runtime.update(cx, |rt, cx| {
            rt.set_checkin_completed_day(Some(current_local_day_key()));
            let bctx = BillingContext {
                session: Some(&jwt),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &completed_board,
            };
            let _ = rt.refresh_board_credits(
                ConsumptionDim::Day,
                "2026-12".into(),
                &bctx,
                cx,
            );
        });
        crate::app::test_support::wait_for_background_worker(
            cx,
            Duration::from_secs(5),
            "jwt refresh_board_credits 401",
            || {
                events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|e| matches!(e, CloudSyncEvent::AuthRequired { .. }))
            },
        );
        assert_eq!(server.hits(), 1);
        {
            let mut seen = events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(seen.iter().any(|e| matches!(
                e,
                CloudSyncEvent::BoardCreditsFetched { .. }
            )));
            seen.clear();
        }

        // 4. Hostile: FlowyApiKey 401 MUST emit CreditsFetched(None) and NEVER AuthRequired.
        let api_key_session = session("flowy-invalid-api-key-999");
        runtime.update(cx, |rt, cx| {
            let bctx = BillingContext {
                session: Some(&api_key_session),
                active_llm: Some(&llm),
                current_credits: &panel_credits,
                current_board_credits: &board_credits,
            };
            let _ = rt.refresh_credits(&bctx, cx);
        });
        crate::app::test_support::wait_for_background_worker(
            cx,
            Duration::from_secs(5),
            "api_key refresh_credits 401",
            || {
                events
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|e| matches!(e, CloudSyncEvent::CreditsFetched { .. }))
            },
        );
        let seen = events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(seen.iter().any(|e| matches!(
            e,
            CloudSyncEvent::CreditsFetched { balance: None, .. }
        )));
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, CloudSyncEvent::AuthRequired { .. })),
            "FlowyApiKey 401 must never trigger CloudSyncEvent::AuthRequired sign-out"
        );

        let _ = std::fs::remove_dir_all(store_root);
    }
}
