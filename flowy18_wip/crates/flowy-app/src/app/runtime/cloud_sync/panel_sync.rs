//! Translates [`CloudSyncEvent`] payloads onto [`flowy_studio::StudioPanel`]
//! and [`crate::prefs::Preferences`] without coupling to `FlowyApp`.

use std::path::Path;

use flowy_studio::{
    AutoCheckinState, BillingMode, ConsumptionDim, CreditsViewState,
    StudioPanel,
};
use gpui::{App, Entity};

use super::{
    CloudSyncEvent, CloudSyncRuntime, TurnUsageFetchOutcome,
    apply_board_credits_outcome, current_local_year_month,
    prepare_board_credits_loading, resolve_credits_update,
    should_apply_billing_update,
};
use crate::prefs::Preferences;

/// Host context passed to [`apply_cloud_sync_event_to_panel`].
pub(in crate::app) struct CloudSyncPanelHost<'a> {
    pub(in crate::app) studio: &'a Entity<StudioPanel>,
    pub(in crate::app) cloud_sync: &'a Entity<CloudSyncRuntime>,
    pub(in crate::app) prefs: &'a mut Preferences,
    pub(in crate::app) store_root: &'a Path,
    pub(in crate::app) session_token: Option<&'a str>,
    pub(in crate::app) on_board_section: bool,
    pub(in crate::app) current_mode: BillingMode,
    pub(in crate::app) current_token: Option<&'a str>,
    pub(in crate::app) current_turn_usage_partition: Option<&'a str>,
}

/// Follow-up action the host shell must execute after panel state is updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum CloudSyncHostFollowUp {
    None,
    SignOut,
    Notice(&'static str),
    AfterCatalogLoaded,
    RefreshBoardCredits { dim: ConsumptionDim, month: String },
    SyncVisibleBoardTurnUsage,
    PollCreditsRequested,
}

/// Applies one [`CloudSyncEvent`] to `host.studio` and `host.prefs` with full
/// generation + credential staleness fencing, returning any shell-level
/// follow-up action.
pub(in crate::app) fn apply_cloud_sync_event_to_panel(
    host: &mut CloudSyncPanelHost<'_>,
    event: &CloudSyncEvent,
    cx: &mut App,
) -> CloudSyncHostFollowUp {
    match event {
        CloudSyncEvent::AuthRequired {
            generation,
            expected_token,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).catalog_generation();
            if !should_apply_billing_update(
                *generation,
                current_generation,
                expected_token,
                host.session_token,
            ) {
                return CloudSyncHostFollowUp::None;
            }
            host.studio.update(cx, |panel, cx| {
                panel.catalog_loading = false;
                cx.notify();
            });
            CloudSyncHostFollowUp::SignOut
        }
        CloudSyncEvent::Notice(key) => CloudSyncHostFollowUp::Notice(key),
        CloudSyncEvent::CatalogRefreshStarted { account_changed } => {
            let account_changed = *account_changed;
            host.studio.update(cx, |panel, cx| {
                panel.cloud_ready = false;
                panel.catalog_loading = true;
                if account_changed {
                    panel.catalog = flowy_agent::ProviderCatalog::new();
                    panel.tiers.clear();
                }
                panel.refresh_env_status(cx);
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::CatalogLoaded {
            generation,
            expected_token,
            effective_tier,
            plan,
            models,
            model_account,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).catalog_generation();
            if !should_apply_billing_update(
                *generation,
                current_generation,
                expected_token,
                host.session_token,
            ) {
                return CloudSyncHostFollowUp::None;
            }
            let effective_tier = *effective_tier;
            host.cloud_sync.update(cx, |rt, _| {
                rt.commit_catalog_loaded(effective_tier);
            });
            host.prefs.plan = *plan;
            host.prefs.model_account.clone_from(model_account);
            let catalog = flowy_agent::ProviderCatalog::new();
            let models = models.clone();
            host.studio.update(cx, |panel, cx| {
                panel.catalog_loading = false;
                panel.cloud_ready = false;
                panel.catalog = catalog;
                panel.catalog.replace(models);
                panel.refresh_env_status(cx);
                cx.notify();
            });
            CloudSyncHostFollowUp::AfterCatalogLoaded
        }
        CloudSyncEvent::CatalogRefreshFailed {
            generation,
            expected_token,
            keep_ready,
            notice,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).catalog_generation();
            if !should_apply_billing_update(
                *generation,
                current_generation,
                expected_token,
                host.session_token,
            ) {
                return CloudSyncHostFollowUp::None;
            }
            let keep_ready = *keep_ready;
            host.studio.update(cx, |panel, cx| {
                panel.catalog_loading = false;
                panel.cloud_ready = keep_ready;
                panel.refresh_env_status(cx);
                cx.notify();
            });
            CloudSyncHostFollowUp::Notice(notice)
        }
        CloudSyncEvent::PublishTiers { views, plan, model } => {
            let views = views.clone();
            let (plan, model) = (*plan, *model);
            host.studio.update(cx, |panel, cx| {
                panel.set_tiers(views, cx);
                panel.plan = plan;
                panel.model = model;
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::TierApplied {
            tier,
            model_id,
            views,
            plan,
        } => {
            host.prefs.model = *tier;
            host.prefs.model_id.clone_from(model_id);
            let save_failed = host.prefs.save_checked(host.store_root).is_err();
            let selected_id = model_id.clone();
            let (tier, plan) = (*tier, *plan);
            let views = views.clone();
            host.studio.update(cx, |panel, cx| {
                panel.catalog.select(selected_id);
                panel.model = tier;
                panel.plan = plan;
                panel.set_tiers(views, cx);
                panel.set_notice(
                    save_failed.then_some("notice.session_storage_failed"),
                    cx,
                );
                panel.notify_cloud_ready(cx);
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::TierApplyFailed {
            notice,
            views,
            plan,
            model,
        } => {
            let (notice, plan, model) = (*notice, *plan, *model);
            let views = views.clone();
            host.studio.update(cx, |panel, cx| {
                panel.cloud_ready = false;
                panel.refresh_env_status(cx);
                panel.set_notice(Some(notice), cx);
                panel.set_tiers(views, cx);
                panel.plan = plan;
                panel.model = model;
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::BillingModeSynced {
            mode,
            mode_changed,
            clear_credits,
            will_hydrate_turn_usage,
        } => {
            let mode = mode.clone();
            let supports_full = mode.supports_full_billing();
            let (mode_changed, clear_credits, will_hydrate) =
                (*mode_changed, *clear_credits, *will_hydrate_turn_usage);
            host.studio.update(cx, |panel, cx| {
                if mode_changed {
                    panel.board_credits.reset_for_mode(mode);
                }
                if clear_credits {
                    panel.credits = CreditsViewState::Unavailable;
                }
                if mode_changed || clear_credits {
                    cx.notify();
                }
            });
            if mode_changed && supports_full && !will_hydrate {
                CloudSyncHostFollowUp::SyncVisibleBoardTurnUsage
            } else {
                CloudSyncHostFollowUp::None
            }
        }
        CloudSyncEvent::CreditsCleared => {
            host.studio.update(cx, |panel, cx| {
                let credits_changed =
                    panel.credits != CreditsViewState::Unavailable;
                if credits_changed {
                    panel.credits = CreditsViewState::Unavailable;
                }
                let board_changed = panel.board_credits.balance
                    != CreditsViewState::Unavailable;
                if board_changed {
                    panel.board_credits.balance = CreditsViewState::Unavailable;
                }
                if credits_changed || board_changed {
                    cx.notify();
                }
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::CreditsLoading => {
            host.studio.update(cx, |panel, cx| {
                panel.credits = CreditsViewState::Loading;
                panel.board_credits.balance = CreditsViewState::Loading;
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::CreditsFetched {
            generation,
            expected_token,
            balance,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).credits_generation();
            if !should_apply_billing_update(
                *generation,
                current_generation,
                expected_token,
                host.current_token,
            ) {
                return CloudSyncHostFollowUp::None;
            }
            let Some(next) = resolve_credits_update(
                &host.studio.read(cx).credits,
                balance.clone(),
            ) else {
                return CloudSyncHostFollowUp::None;
            };
            host.studio.update(cx, |panel, cx| {
                panel.credits = next.clone();
                panel.board_credits.balance = next;
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::CheckinStarted => {
            host.studio.update(cx, |panel, cx| {
                panel.board_credits.checkin_state = AutoCheckinState::InFlight;
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::CheckinFinished {
            generation,
            expected_token,
            state,
            balance,
            granted_fresh,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).checkin_generation();
            if !host.current_mode.supports_auto_checkin()
                || !should_apply_billing_update(
                    *generation,
                    current_generation,
                    expected_token,
                    host.current_token,
                )
            {
                return CloudSyncHostFollowUp::None;
            }
            if matches!(state, AutoCheckinState::Completed { .. }) {
                host.cloud_sync.update(cx, |rt, _| {
                    rt.mark_checkin_completed_today();
                });
            }
            let state = state.clone();
            let balance = balance.clone();
            host.studio.update(cx, |panel, cx| {
                panel.board_credits.checkin_state = state;
                if let Some(balance_state) = balance {
                    panel.credits = balance_state.clone();
                    panel.board_credits.balance = balance_state;
                }
                cx.notify();
            });
            if *granted_fresh && host.on_board_section {
                let existing =
                    host.studio.read(cx).board_credits.checkin_month.clone();
                let month = if existing.is_empty() {
                    current_local_year_month()
                } else {
                    existing
                };
                let dim = host.cloud_sync.read(cx).board_credits_dim();
                return CloudSyncHostFollowUp::RefreshBoardCredits {
                    dim,
                    month,
                };
            }
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::BoardCreditsLoading { dim, month } => {
            let dim = *dim;
            let month = month.clone();
            host.studio.update(cx, |panel, cx| {
                prepare_board_credits_loading(
                    &mut panel.board_credits,
                    dim,
                    &month,
                );
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::BoardCreditsFetched {
            generation,
            expected_token,
            dim,
            outcome,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).board_credits_generation();
            if !host.current_mode.supports_full_billing()
                || !should_apply_billing_update(
                    *generation,
                    current_generation,
                    expected_token,
                    host.current_token,
                )
            {
                return CloudSyncHostFollowUp::None;
            }
            let dim = *dim;
            host.studio.update(cx, |panel, cx| {
                apply_board_credits_outcome(
                    &mut panel.credits,
                    &mut panel.board_credits,
                    dim,
                    outcome,
                );
                cx.notify();
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::TurnUsageHydrated {
            generation,
            partition_key,
            entries,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).turn_usage_generation();
            if !host.current_mode.supports_full_billing()
                || *generation != current_generation
                || host.current_turn_usage_partition
                    != Some(partition_key.as_str())
            {
                return CloudSyncHostFollowUp::None;
            }
            let entries = std::sync::Arc::clone(entries);
            host.studio.update(cx, |panel, cx| {
                if panel
                    .board_credits
                    .turn_usage_mut()
                    .hydrate_settled(entries.iter().cloned())
                    > 0
                {
                    cx.notify();
                }
            });
            CloudSyncHostFollowUp::SyncVisibleBoardTurnUsage
        }
        CloudSyncEvent::TurnUsageLoading {
            generation,
            partition_key,
            turn_id,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).turn_usage_generation();
            if !host.current_mode.supports_full_billing()
                || *generation != current_generation
                || host.current_turn_usage_partition
                    != Some(partition_key.as_str())
            {
                return CloudSyncHostFollowUp::None;
            }
            let turn_id = turn_id.clone();
            host.studio.update(cx, |panel, cx| {
                if panel.board_credits.turn_usage_mut().mark_loading(turn_id) {
                    cx.notify();
                }
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::TurnUsageFetched {
            generation,
            partition_key,
            turn_id,
            outcome,
        } => {
            let current_generation =
                host.cloud_sync.read(cx).turn_usage_generation();
            // Fence by `(generation, account+origin partition)` rather than raw
            // rotating JWT `access_token` so token refresh never strands Loading.
            let accepted = host.current_mode.supports_full_billing()
                && *generation == current_generation
                && host.current_turn_usage_partition
                    == Some(partition_key.as_str());
            let turn_id = turn_id.clone();
            if !accepted {
                host.studio.update(cx, |panel, cx| {
                    if panel
                        .board_credits
                        .turn_usage_mut()
                        .clear_loading(&turn_id)
                    {
                        cx.notify();
                    }
                });
                return CloudSyncHostFollowUp::None;
            }
            let outcome = outcome.clone();
            host.studio.update(cx, |panel, cx| {
                let cache = panel.board_credits.turn_usage_mut();
                let changed = match outcome {
                    TurnUsageFetchOutcome::Provisional(usage) => {
                        cache.apply_provisional(usage)
                    }
                    TurnUsageFetchOutcome::Settled(usage) => {
                        cache.apply_settled(usage)
                    }
                    TurnUsageFetchOutcome::Failed => cache.mark_failed(turn_id),
                };
                if changed {
                    cx.notify();
                }
            });
            CloudSyncHostFollowUp::None
        }
        CloudSyncEvent::PollCreditsRequested => {
            CloudSyncHostFollowUp::PollCreditsRequested
        }
    }
}

#[cfg(test)]
mod tests {
    use flowy_agent::{CatalogModel, Plan};
    use flowy_studio::{AutoCheckinState, BillingMode};
    use gpui::TestAppContext;

    use super::{
        CloudSyncEvent, CloudSyncHostFollowUp, CloudSyncPanelHost,
        apply_cloud_sync_event_to_panel,
    };
    use crate::app::test_support::{open_sized_app, test_root};
    use crate::prefs::Preferences;

    #[gpui::test]
    fn stale_catalog_and_checkin_events_never_poison_runtime_state(
        cx: &TestAppContext,
    ) {
        let root = test_root("cloud-sync-fencing");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (studio, cloud_sync) = app.read_with(&vcx, |app, _| {
            (app.studio.clone(), app.cloud_sync.clone())
        });

        vcx.update(|_window, cx| {
            let mut prefs = Preferences::default();
            let catalog_gen = cloud_sync.read(cx).catalog_generation();
            let checkin_gen = cloud_sync.read(cx).checkin_generation();

            // 1. Stale CheckinFinished (mismatched token or non-JWT mode) must
            //    not populate `checkin_completed_day`.
            let stale_checkin = CloudSyncEvent::CheckinFinished {
                generation: checkin_gen,
                expected_token: "old-jwt".into(),
                state: AutoCheckinState::Completed {
                    credits_granted: 10,
                    checked_at: Some("2026-12-06".into()),
                    already_checked: false,
                },
                balance: None,
                granted_fresh: true,
            };
            let mut host = CloudSyncPanelHost {
                studio: &studio,
                cloud_sync: &cloud_sync,
                prefs: &mut prefs,
                store_root: &root,
                session_token: Some("new-jwt"),
                on_board_section: false,
                current_mode: BillingMode::FlowyCloudJwt,
                current_token: Some("new-jwt"),
                current_turn_usage_partition: Some("acct-part-1"),
            };
            let follow_up =
                apply_cloud_sync_event_to_panel(&mut host, &stale_checkin, cx);
            assert_eq!(follow_up, CloudSyncHostFollowUp::None);
            assert_eq!(cloud_sync.read(cx).checkin_completed_day(), None);

            // 2. Stale AuthRequired must never sign out the current user.
            let stale_auth = CloudSyncEvent::AuthRequired {
                generation: catalog_gen,
                expected_token: "old-jwt".into(),
            };
            let mut host = CloudSyncPanelHost {
                studio: &studio,
                cloud_sync: &cloud_sync,
                prefs: &mut prefs,
                store_root: &root,
                session_token: Some("new-jwt"),
                on_board_section: false,
                current_mode: BillingMode::FlowyCloudJwt,
                current_token: Some("new-jwt"),
                current_turn_usage_partition: Some("acct-part-1"),
            };
            assert_eq!(
                apply_cloud_sync_event_to_panel(&mut host, &stale_auth, cx),
                CloudSyncHostFollowUp::None
            );

            // 3. Stale CatalogLoaded must not overwrite `effective_tier` or `prefs.plan`.
            let tier2_plan = Plan::from_effective_tier(2);
            let stale_catalog = CloudSyncEvent::CatalogLoaded {
                generation: catalog_gen,
                expected_token: "old-jwt".into(),
                effective_tier: 2,
                plan: tier2_plan,
                models: vec![CatalogModel::default()],
                model_account: "stale-acct".into(),
            };
            let mut host = CloudSyncPanelHost {
                studio: &studio,
                cloud_sync: &cloud_sync,
                prefs: &mut prefs,
                store_root: &root,
                session_token: Some("new-jwt"),
                on_board_section: false,
                current_mode: BillingMode::FlowyCloudJwt,
                current_token: Some("new-jwt"),
                current_turn_usage_partition: Some("acct-part-1"),
            };
            assert_eq!(
                apply_cloud_sync_event_to_panel(&mut host, &stale_catalog, cx),
                CloudSyncHostFollowUp::None
            );
            assert_eq!(cloud_sync.read(cx).effective_tier(), 0);
            assert_eq!(prefs.plan, Plan::Free);

            // 4. Matching generation + token commits both `effective_tier` and `checkin_completed_day`.
            let fresh_catalog = CloudSyncEvent::CatalogLoaded {
                generation: catalog_gen,
                expected_token: "new-jwt".into(),
                effective_tier: 2,
                plan: tier2_plan,
                models: vec![CatalogModel::default()],
                model_account: "fresh-acct".into(),
            };
            let mut host = CloudSyncPanelHost {
                studio: &studio,
                cloud_sync: &cloud_sync,
                prefs: &mut prefs,
                store_root: &root,
                session_token: Some("new-jwt"),
                on_board_section: false,
                current_mode: BillingMode::FlowyCloudJwt,
                current_token: Some("new-jwt"),
                current_turn_usage_partition: Some("acct-part-1"),
            };
            assert_eq!(
                apply_cloud_sync_event_to_panel(&mut host, &fresh_catalog, cx),
                CloudSyncHostFollowUp::AfterCatalogLoaded
            );
            assert_eq!(cloud_sync.read(cx).effective_tier(), 2);
            assert_eq!(prefs.plan, tier2_plan);

            let fresh_checkin = CloudSyncEvent::CheckinFinished {
                generation: checkin_gen,
                expected_token: "new-jwt".into(),
                state: AutoCheckinState::Completed {
                    credits_granted: 10,
                    checked_at: Some("2026-12-06".into()),
                    already_checked: false,
                },
                balance: None,
                granted_fresh: false,
            };
            let mut host = CloudSyncPanelHost {
                studio: &studio,
                cloud_sync: &cloud_sync,
                prefs: &mut prefs,
                store_root: &root,
                session_token: Some("new-jwt"),
                on_board_section: false,
                current_mode: BillingMode::FlowyCloudJwt,
                current_token: Some("new-jwt"),
                current_turn_usage_partition: Some("acct-part-1"),
            };
            assert_eq!(
                apply_cloud_sync_event_to_panel(&mut host, &fresh_checkin, cx),
                CloudSyncHostFollowUp::None
            );
            assert!(cloud_sync.read(cx).checkin_completed_day().is_some());

            // 5. TurnUsageFetched fences by `(generation, partition_key)` so
            //    rotating JWT `access_token` applies cleanly without stranding Loading,
            //    while a stale partition drop clears Loading safely.
            let turn_gen = cloud_sync.read(cx).turn_usage_generation();
            let mut host = CloudSyncPanelHost {
                studio: &studio,
                cloud_sync: &cloud_sync,
                prefs: &mut prefs,
                store_root: &root,
                session_token: Some("rotated-jwt-v2"),
                on_board_section: false,
                current_mode: BillingMode::FlowyCloudJwt,
                current_token: Some("rotated-jwt-v2"),
                current_turn_usage_partition: Some("acct-part-1"),
            };
            apply_cloud_sync_event_to_panel(
                &mut host,
                &CloudSyncEvent::TurnUsageLoading {
                    generation: turn_gen,
                    partition_key: "acct-part-1".into(),
                    turn_id: "t-jwt-rot".into(),
                },
                cx,
            );
            assert!(
                studio
                    .read(cx)
                    .board_credits
                    .turn_usage
                    .is_loading("t-jwt-rot")
            );
            apply_cloud_sync_event_to_panel(
                &mut host,
                &CloudSyncEvent::TurnUsageFetched {
                    generation: turn_gen,
                    partition_key: "acct-part-1".into(),
                    turn_id: "t-jwt-rot".into(),
                    outcome: super::TurnUsageFetchOutcome::Settled(
                        flowy_studio::TurnCreditsUsage {
                            turn_id: "t-jwt-rot".into(),
                            session_id: Some("s-1".into()),
                            call_count: 2,
                            credits_consumed: 40,
                            calls: Vec::new(),
                        },
                    ),
                },
                cx,
            );
            assert!(
                studio
                    .read(cx)
                    .board_credits
                    .turn_usage
                    .is_settled("t-jwt-rot")
            );

            // Stale TurnUsageLoading from an old generation or different account
            // must be ignored so sign-out / account switch never strands Loading.
            apply_cloud_sync_event_to_panel(
                &mut host,
                &CloudSyncEvent::TurnUsageLoading {
                    generation: turn_gen.wrapping_add(1),
                    partition_key: "acct-part-1".into(),
                    turn_id: "t-stale-loading-gen".into(),
                },
                cx,
            );
            apply_cloud_sync_event_to_panel(
                &mut host,
                &CloudSyncEvent::TurnUsageLoading {
                    generation: turn_gen,
                    partition_key: "other-acct".into(),
                    turn_id: "t-stale-loading-part".into(),
                },
                cx,
            );
            assert!(
                !studio
                    .read(cx)
                    .board_credits
                    .turn_usage
                    .is_loading("t-stale-loading-gen")
            );
            assert!(
                !studio
                    .read(cx)
                    .board_credits
                    .turn_usage
                    .is_loading("t-stale-loading-part")
            );

            // Stale partition drop unsticks Loading cleanly (never strands Loading).
            apply_cloud_sync_event_to_panel(
                &mut host,
                &CloudSyncEvent::TurnUsageLoading {
                    generation: turn_gen,
                    partition_key: "acct-part-1".into(),
                    turn_id: "t-stale-drop".into(),
                },
                cx,
            );
            apply_cloud_sync_event_to_panel(
                &mut host,
                &CloudSyncEvent::TurnUsageFetched {
                    generation: turn_gen,
                    partition_key: "other-acct".into(),
                    turn_id: "t-stale-drop".into(),
                    outcome: super::TurnUsageFetchOutcome::Failed,
                },
                cx,
            );
            assert!(
                !studio
                    .read(cx)
                    .board_credits
                    .turn_usage
                    .is_loading("t-stale-drop")
            );
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
