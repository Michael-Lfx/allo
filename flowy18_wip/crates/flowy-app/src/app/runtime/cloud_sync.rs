//! Cloud model catalog, entitlement tier routing, 4-tier honest billing sync,
//! and automatic daily check-in orchestration.

use std::time::Duration;

use chrono::Datelike;
use flowy_auth::{AuthClient, AuthError};
use gpui::Context;

use super::background_worker::{self, WorkerFailure};
use crate::app::{FlowyApp, Section};

const BOARD_PAGE_SIZE: u32 = 20;
const FLOWY_API_KEY_PREFIX: &str = "flowy-";
const FLOWY_USER_KEY_PREFIX: &str = "sk-";

fn is_flowy_session_api_key(token: &str) -> bool {
    token.starts_with(FLOWY_API_KEY_PREFIX)
        || token.starts_with(FLOWY_USER_KEY_PREFIX)
}

fn active_llm_flowy_api_key<'a>(
    active_llm: Option<&'a flowy_agent::LlmConfig>,
    configured_api_base: Option<&str>,
) -> Option<&'a str> {
    let llm = active_llm?;
    if !llm.uses_live() {
        return None;
    }
    let key = llm
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())?;
    if key.starts_with(FLOWY_API_KEY_PREFIX) {
        return Some(key);
    }
    if key.starts_with(FLOWY_USER_KEY_PREFIX)
        && flowy_agent::is_trusted_flowy_origin(
            &llm.base_url,
            configured_api_base,
        )
    {
        return Some(key);
    }
    None
}

fn cloud_model_config(
    tier: flowy_agent::Model,
    model: &flowy_agent::CatalogModel,
    token: &str,
) -> flowy_agent::LlmConfig {
    flowy_agent::LlmConfig {
        api_key: (!token.trim().is_empty()).then(|| token.to_owned()),
        base_url: model.endpoint.clone(),
        model: model.id.clone(),
        provider: "flowy".into(),
        context_window: model.context_window,
        max_tokens: model.max_tokens,
        supports_vision: Some(flowy_agent::supports_vision(tier, Some(model))),
    }
}

/// Current local calendar year-month string (`YYYY-MM`) for check-in calendar queries.
#[must_use]
pub(in crate::app) fn current_local_year_month() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}

/// Current local calendar day key `(year, month, day)` for daily check-in dedupe.
#[must_use]
pub(in crate::app) fn current_local_day_key() -> (i32, u32, u32) {
    let now = chrono::Local::now();
    (now.year(), now.month(), now.day())
}

/// Honest 4-tier billing mode detection from the current auth session and active
/// LLM configuration.
///
/// - Flowy `flowy-` key or trusted-origin `sk-` user API key -> [`flowy_studio::BillingMode::FlowyApiKey`] (balance-only)
/// - Third-party / BYOK live provider -> [`flowy_studio::BillingMode::CustomThirdPartyKey`]
/// - Signed-in Flowy cloud JWT -> [`flowy_studio::BillingMode::FlowyCloudJwt`]
/// - No active session or key -> [`flowy_studio::BillingMode::SignedOut`]
#[must_use]
pub(in crate::app) fn detect_billing_mode(
    session: Option<&crate::session::Session>,
    active_llm: Option<&flowy_agent::LlmConfig>,
) -> flowy_studio::BillingMode {
    let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
    detect_billing_mode_with_origin(
        session,
        active_llm,
        configured_api_base.as_deref(),
    )
}

fn detect_billing_mode_with_origin(
    session: Option<&crate::session::Session>,
    active_llm: Option<&flowy_agent::LlmConfig>,
    configured_api_base: Option<&str>,
) -> flowy_studio::BillingMode {
    if active_llm_flowy_api_key(active_llm, configured_api_base).is_some() {
        return flowy_studio::BillingMode::FlowyApiKey;
    }
    if let Some(llm) = active_llm
        && llm.uses_live()
    {
        let provider = llm.provider.trim();
        let is_third_party =
            !provider.is_empty() && provider != "flowy" && provider != "mock";
        if is_third_party {
            return flowy_studio::BillingMode::CustomThirdPartyKey {
                provider: provider.to_owned(),
            };
        }
    }
    if let Some(token) = session
        .map(|s| s.access_token.trim())
        .filter(|token| !token.is_empty())
    {
        if is_flowy_session_api_key(token) {
            return flowy_studio::BillingMode::FlowyApiKey;
        }
        return flowy_studio::BillingMode::FlowyCloudJwt;
    }
    flowy_studio::BillingMode::SignedOut
}

/// Resolves the credential eligible for Flowy billing endpoints under the
/// detected [`flowy_studio::BillingMode`]. Returns `None` for third-party/BYOK
/// keys and signed-out states so third-party credentials are never sent to Flowy.
#[must_use]
pub(in crate::app) fn billing_token(
    session: Option<&crate::session::Session>,
    active_llm: Option<&flowy_agent::LlmConfig>,
) -> Option<String> {
    let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
    billing_token_with_origin(
        session,
        active_llm,
        configured_api_base.as_deref(),
    )
}

fn billing_token_with_origin(
    session: Option<&crate::session::Session>,
    active_llm: Option<&flowy_agent::LlmConfig>,
    configured_api_base: Option<&str>,
) -> Option<String> {
    match detect_billing_mode_with_origin(
        session,
        active_llm,
        configured_api_base,
    ) {
        flowy_studio::BillingMode::FlowyCloudJwt => session
            .map(|s| s.access_token.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
        flowy_studio::BillingMode::FlowyApiKey => {
            active_llm_flowy_api_key(active_llm, configured_api_base)
                .or_else(|| {
                    session
                        .map(|s| s.access_token.trim())
                        .filter(|t| is_flowy_session_api_key(t))
                })
                .map(str::to_owned)
        }
        flowy_studio::BillingMode::CustomThirdPartyKey { .. }
        | flowy_studio::BillingMode::SignedOut => None,
    }
}

/// Staleness guard shared by all async cloud billing refreshes: requires both
/// matching request generation and unchanged account token so sign-out or
/// account switches can never bleed stale data across sessions.
#[must_use]
pub(in crate::app) fn should_apply_billing_update(
    expected_generation: u64,
    current_generation: u64,
    expected_token: &str,
    current_token: Option<&str>,
) -> bool {
    expected_generation == current_generation
        && current_token == Some(expected_token)
}

/// Single-flight and capability gate for automatic daily check-in.
/// Allowed for [`flowy_studio::BillingMode::FlowyCloudJwt`] ONLY.
#[must_use]
pub(in crate::app) const fn auto_checkin_allowed(
    mode: &flowy_studio::BillingMode,
    state: &flowy_studio::AutoCheckinState,
    completed_day: Option<(i32, u32, u32)>,
    today: (i32, u32, u32),
    force_retry: bool,
) -> bool {
    if !mode.supports_auto_checkin() {
        return false;
    }
    if matches!(state, flowy_studio::AutoCheckinState::InFlight) {
        return false;
    }
    if !force_retry
        && matches!(state, flowy_studio::AutoCheckinState::Completed { .. })
        && matches!(completed_day, Some(day) if day.0 == today.0 && day.1 == today.1 && day.2 == today.2)
    {
        return false;
    }
    true
}

/// Refresh is single-flight: one request at a time, for a signed-in session
/// that is not running a turn.
pub(in crate::app) const fn catalog_refresh_allowed(
    loading: bool,
    has_session: bool,
    busy: bool,
) -> bool {
    !loading && has_session && !busy
}

impl FlowyApp {
    pub(in crate::app) fn disconnected_config() -> flowy_agent::LlmConfig {
        flowy_agent::LlmConfig {
            api_key: None,
            base_url: String::new(),
            model: String::new(),
            provider: "flowy".into(),
            ..flowy_agent::LlmConfig::default()
        }
    }

    const fn plan_for_effective_tier(tier: u8) -> flowy_agent::Plan {
        flowy_agent::Plan::from_effective_tier(tier)
    }

    /// Builds the three tier rows from the current catalog and entitlement.
    /// Raw model ids stay in this layer; the menu only receives display data.
    fn tier_views(
        &self,
        cx: &Context<'_, Self>,
    ) -> Vec<flowy_studio::TierView> {
        let models = &self.studio.read(cx).catalog.models;
        flowy_agent::CLOUD_TIERS
            .iter()
            .map(|spec| {
                let resolved =
                    match flowy_agent::resolve_tier(spec.tier, models) {
                        flowy_agent::TierResolution::Available(model) => {
                            Some(model)
                        }
                        flowy_agent::TierResolution::Unavailable => None,
                    };
                let unavailable = resolved.is_none();
                let locked = flowy_agent::is_locked(
                    spec.tier,
                    self.effective_tier,
                    resolved,
                );
                flowy_studio::TierView {
                    tier: spec.tier,
                    pro_badge: spec.pro_badge,
                    locked,
                    unavailable,
                    selected: self.prefs.model == spec.tier,
                }
            })
            .collect()
    }

    pub(in crate::app) fn publish_tier_state(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let views = self.tier_views(cx);
        let plan = Self::plan_for_effective_tier(self.effective_tier);
        self.studio.update(cx, |panel, cx| {
            panel.set_tiers(views, cx);
            panel.plan = plan;
            panel.model = self.prefs.model;
            cx.notify();
        });
    }

    /// Applies one cloud tier. This is the single place that turns a tier into
    /// an agent configuration; every entry (menu, boot, catalog refresh) goes
    /// through it.
    pub(in crate::app) fn select_tier(
        &mut self,
        tier: flowy_agent::Model,
        cx: &mut Context<'_, Self>,
    ) {
        if !tier.is_cloud() {
            // Flex BYOK is deferred; keep the option documented but inert.
            self.note("notice.model_unavailable", cx);
            return;
        }
        if self.catalog_loading {
            return;
        }
        let Some(session) = self.auth.session.clone() else {
            return;
        };
        if session.access_token.trim().is_empty()
            || self.studio.read(cx).agent.turn_status().is_busy()
        {
            return;
        }
        let models = self.studio.read(cx).catalog.models.clone();
        let flowy_agent::TierResolution::Available(model) =
            flowy_agent::resolve_tier(tier, &models)
        else {
            // Never move the selected tier onto a model that cannot be
            // routed: the chip would claim a tier the agent is not using.
            self.publish_tier_state(cx);
            self.note("notice.model_unavailable", cx);
            return;
        };
        let model = model.clone();
        if flowy_agent::is_locked(tier, self.effective_tier, Some(&model)) {
            // Keep the current route; the locked row is a discovery surface.
            self.publish_tier_state(cx);
            self.note("notice.upgrade_later", cx);
            return;
        }
        let config = cloud_model_config(tier, &model, &session.access_token);
        match self.studio.read(cx).agent.apply_config(config) {
            Ok(()) => {
                self.applied_tier = Some(tier);
                self.prefs.model = tier;
                self.prefs.model_id.clone_from(&model.id);
                let save_failed =
                    self.prefs.save_checked(self.store.root()).is_err();
                let selected_id = model.id.clone();
                self.studio.update(cx, |panel, cx| {
                    panel.catalog.select(selected_id);
                    panel.model = tier;
                    panel.set_notice(
                        save_failed.then_some("notice.session_storage_failed"),
                        cx,
                    );
                    panel.notify_cloud_ready(cx);
                });
                self.publish_tier_state(cx);
            }
            Err(key) => {
                self.applied_tier = None;
                self.studio.update(cx, |panel, cx| {
                    panel.cloud_ready = false;
                    panel.refresh_env_status(cx);
                    panel.set_notice(Some(key), cx);
                });
                self.publish_tier_state(cx);
            }
        }
    }

    pub(in crate::app) fn apply_selected_tier(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.prefs.model.is_cloud() {
            self.prefs.model = flowy_agent::Model::Lite;
        }
        self.select_tier(self.prefs.model, cx);
    }

    pub(in crate::app) fn refresh_models(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let busy = self.studio.read(cx).agent.turn_status().is_busy();
        let signed_in = self.auth.session.is_some();
        if !catalog_refresh_allowed(self.catalog_loading, signed_in, busy) {
            tracing::debug!(
                target: "flowy.boot",
                stage = "FlowyApp::refresh_models",
                loading = self.catalog_loading,
                signed_in,
                busy,
                "skip"
            );
            return;
        }
        let Some(session) = self.auth.session.clone() else {
            return;
        };
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::refresh_models",
            "fetch available_models"
        );
        let client = AuthClient::from_env();
        let account = session
            .user_id
            .map(|id| format!("{}:{id}", client.config().effective_base_url()));
        self.catalog_loading = true;
        let was_ready = self.studio.read(cx).cloud_ready;
        self.studio.update(cx, |panel, cx| {
            panel.cloud_ready = false;
            panel.catalog_loading = true;
            panel.refresh_env_status(cx);
            cx.notify();
        });
        if account.is_some()
            && account.as_deref() != Some(self.prefs.model_account.as_str())
        {
            self.effective_tier = 0;
            self.applied_tier = None;
            self.studio.update(cx, |panel, _| {
                panel.cloud_ready = false;
                panel.catalog = flowy_agent::ProviderCatalog::new();
                // The previous account's tier rows are meaningless now.
                panel.tiers.clear();
            });
        }
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        let token = session.access_token;
        self.catalog_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-models",
            move || client.available_models(&token),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |app, result, cx| {
                if generation != app.catalog_generation
                    || app.auth.session.is_none()
                {
                    return;
                }
                app.catalog_loading = false;
                app.studio.update(cx, |panel, _| {
                    panel.catalog_loading = false;
                });
                match result {
                    Ok(result) => {
                        // `effectiveModelTier` is the server's authoritative
                        // entitlement: it covers unexpired personal plans and
                        // team seats. `currentPlan` is display-only.
                        app.effective_tier =
                            u8::try_from(result.effective_model_tier.max(0))
                                .unwrap_or(0)
                                .min(2);
                        app.prefs.plan =
                            Self::plan_for_effective_tier(app.effective_tier);
                        let models = result
                            .cloud
                            .into_iter()
                            .map(|m| flowy_agent::CatalogModel {
                                id: m.id,
                                name: m.name,
                                endpoint: m.endpoint,
                                context_window: m.context_window,
                                max_tokens: m.max_tokens,
                                credit_rate: m.credit_rate,
                                min_tier_level: u8::try_from(
                                    m.min_tier_level.max(0),
                                )
                                .unwrap_or(0)
                                .min(2),
                                supports_vision: m.supports_vision,
                            })
                            .collect::<Vec<_>>();
                        app.prefs.model_account = account.unwrap_or_default();
                        let catalog = flowy_agent::ProviderCatalog::new();
                        app.studio.update(cx, |panel, cx| {
                            panel.cloud_ready = false;
                            panel.catalog = catalog;
                            panel.catalog.replace(models);
                            panel.refresh_env_status(cx);
                            cx.notify();
                        });
                        app.publish_tier_state(cx);
                        app.apply_selected_tier(cx);
                        let _ = app.prefs.save_checked(app.store.root());
                    }
                    Err(AuthError::AuthRequired) => app.sign_out(cx),
                    Err(error) => {
                        let keep_ready =
                            was_ready && app.applied_tier.is_some();
                        app.studio.update(cx, |panel, cx| {
                            panel.cloud_ready = keep_ready;
                            panel.refresh_env_status(cx);
                            cx.notify();
                        });
                        app.note(error.key(), cx);
                    }
                }
            },
        ) {
            self.catalog_task = Some(task);
        }
    }

    fn current_billing_mode(
        &self,
        cx: &Context<'_, Self>,
    ) -> flowy_studio::BillingMode {
        let llm = self.studio.read(cx).agent.current_config();
        detect_billing_mode(self.auth.session.as_ref(), Some(&llm))
    }

    fn current_billing_token(&self, cx: &Context<'_, Self>) -> Option<String> {
        let llm = self.studio.read(cx).agent.current_config();
        billing_token(self.auth.session.as_ref(), Some(&llm))
    }

    /// Reconciles `StudioPanel.board_credits.billing_mode` with the active auth
    /// session and LLM configuration, clearing prior account data and canceling
    /// in-flight billing tasks whenever the billing tier changes.
    pub(in crate::app) fn sync_billing_mode(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> flowy_studio::BillingMode {
        let mode = self.current_billing_mode(cx);
        let mut mode_changed = false;
        self.studio.update(cx, |panel, cx| {
            mode_changed = panel.board_credits.billing_mode != mode;
            if mode_changed {
                panel.board_credits.reset_for_mode(mode.clone());
            }
            let credits_changed = !mode.supports_balance()
                && panel.credits != flowy_studio::CreditsViewState::Unavailable;
            if credits_changed {
                panel.credits = flowy_studio::CreditsViewState::Unavailable;
            }
            if mode_changed || credits_changed {
                cx.notify();
            }
        });
        if mode_changed {
            self.credits_generation = self.credits_generation.wrapping_add(1);
            self.credits_task = None;
            self.board_credits_generation =
                self.board_credits_generation.wrapping_add(1);
            self.board_credits_task = None;
            self.checkin_generation = self.checkin_generation.wrapping_add(1);
            self.checkin_task = None;
            self.checkin_completed_day = None;
            self.turn_usage_generation =
                self.turn_usage_generation.wrapping_add(1);
            self.turn_usage_tasks.clear();
        }
        mode
    }

    /// Refresh the account-scoped credit balance. Results are keyed by a
    /// generation and by the credential that produced them, so a slow response
    /// can never overwrite a newer refresh or another account's balance.
    /// Background failures only affect the display state; they never sign the
    /// user out.
    pub(in crate::app) fn refresh_credits(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let mode = self.sync_billing_mode(cx);
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::refresh_credits",
            ?mode,
            "enter"
        );
        let Some(token) = self.current_billing_token(cx) else {
            self.studio.update(cx, |panel, cx| {
                let credits_changed = panel.credits
                    != flowy_studio::CreditsViewState::Unavailable;
                if credits_changed {
                    panel.credits = flowy_studio::CreditsViewState::Unavailable;
                }
                let board_changed = panel.board_credits.balance
                    != flowy_studio::CreditsViewState::Unavailable;
                if board_changed {
                    panel.board_credits.balance =
                        flowy_studio::CreditsViewState::Unavailable;
                }
                if credits_changed || board_changed {
                    cx.notify();
                }
            });
            return;
        };
        let client = AuthClient::from_env();
        self.credits_generation = self.credits_generation.wrapping_add(1);
        let generation = self.credits_generation;
        let token_marker = token.clone();
        if matches!(
            self.studio.read(cx).credits,
            flowy_studio::CreditsViewState::Unavailable
                | flowy_studio::CreditsViewState::Error
        ) {
            self.studio.update(cx, |panel, cx| {
                panel.credits = flowy_studio::CreditsViewState::Loading;
                panel.board_credits.balance =
                    flowy_studio::CreditsViewState::Loading;
                cx.notify();
            });
        }
        self.credits_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-credits",
            move || client.credits_balance(&token),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |app, result, cx| {
                let current_token = app.current_billing_token(cx);
                if !should_apply_billing_update(
                    generation,
                    app.credits_generation,
                    &token_marker,
                    current_token.as_deref(),
                ) {
                    return;
                }
                let next = if let Ok(balance) = result {
                    credits_state_from_balance(balance)
                } else {
                    if matches!(
                        app.studio.read(cx).credits,
                        flowy_studio::CreditsViewState::Ready { .. }
                    ) {
                        // Keep the last confirmed balance; a single failed
                        // poll must not blank it.
                        return;
                    }
                    flowy_studio::CreditsViewState::Error
                };
                app.studio.update(cx, |panel, cx| {
                    panel.credits = next.clone();
                    panel.board_credits.balance = next;
                    cx.notify();
                });
            },
        ) {
            self.credits_task = Some(task);
        }
    }

    /// Triggers automatic daily check-in (`POST /credits/checkin`) for
    /// [`flowy_studio::BillingMode::FlowyCloudJwt`] ONLY.
    ///
    /// Single-flight and guarded by `(checkin_generation, token_marker)` so
    /// logout or account switches can never bleed state across accounts.
    /// Background failures NEVER sign out the user.
    pub(in crate::app) fn trigger_daily_checkin(
        &mut self,
        force_retry: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let mode = self.sync_billing_mode(cx);
        let today = current_local_day_key();
        let current_state =
            self.studio.read(cx).board_credits.checkin_state.clone();
        if !auto_checkin_allowed(
            &mode,
            &current_state,
            self.checkin_completed_day,
            today,
            force_retry,
        ) {
            return;
        }
        let Some(token) = self.current_billing_token(cx) else {
            return;
        };
        self.checkin_generation = self.checkin_generation.wrapping_add(1);
        let generation = self.checkin_generation;
        let token_marker = token.clone();
        self.studio.update(cx, |panel, cx| {
            panel.board_credits.checkin_state =
                flowy_studio::AutoCheckinState::InFlight;
            cx.notify();
        });
        let client = AuthClient::from_env();
        self.checkin_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-checkin",
            move || client.credits_checkin(&token),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |app, result, cx| {
                let current_mode = app.current_billing_mode(cx);
                let current_token = app.current_billing_token(cx);
                if !current_mode.supports_auto_checkin()
                    || !should_apply_billing_update(
                        generation,
                        app.checkin_generation,
                        &token_marker,
                        current_token.as_deref(),
                    )
                {
                    return;
                }
                match result {
                    Ok(res) => {
                        app.checkin_completed_day =
                            Some(current_local_day_key());
                        let granted_fresh =
                            !res.already_checked_in && res.granted_points > 0;
                        let next_balance =
                            res.balance.map(credits_state_from_balance);
                        app.studio.update(cx, |panel, cx| {
                            panel.board_credits.checkin_state =
                                flowy_studio::AutoCheckinState::Completed {
                                    credits_granted: res.granted_points,
                                    checked_at: res.check_in_at,
                                    already_checked: res.already_checked_in,
                                };
                            if let Some(balance_state) = next_balance {
                                panel.credits = balance_state.clone();
                                panel.board_credits.balance = balance_state;
                            }
                            cx.notify();
                        });
                        if granted_fresh && app.section == Section::Board {
                            let month = {
                                let existing = app
                                    .studio
                                    .read(cx)
                                    .board_credits
                                    .checkin_month
                                    .clone();
                                if existing.is_empty() {
                                    current_local_year_month()
                                } else {
                                    existing
                                }
                            };
                            app.refresh_board_credits(
                                app.board_credits_dim,
                                month,
                                cx,
                            );
                        }
                    }
                    Err(_) => {
                        app.studio.update(cx, |panel, cx| {
                            panel.board_credits.checkin_state =
                                flowy_studio::AutoCheckinState::Failed;
                            cx.notify();
                        });
                    }
                }
            },
        ) {
            self.checkin_task = Some(task);
        }
    }

    /// Refreshes Progress Board cloud billing datasets according to the honest
    /// 4-tier [`flowy_studio::BillingMode`].
    pub(in crate::app) fn refresh_board_credits(
        &mut self,
        dim: flowy_studio::ConsumptionDim,
        month: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.board_credits_dim = dim;
        let mode = self.sync_billing_mode(cx);
        match mode {
            flowy_studio::BillingMode::SignedOut
            | flowy_studio::BillingMode::CustomThirdPartyKey { .. } => return,
            flowy_studio::BillingMode::FlowyApiKey => {
                // `flowy-` / `sk-` Flowy API key only authorizes `/credits/balance` (`authKey`).
                self.refresh_credits(cx);
                return;
            }
            flowy_studio::BillingMode::FlowyCloudJwt => {}
        }
        let Some(token) = self.current_billing_token(cx) else {
            return;
        };
        self.trigger_daily_checkin(false, cx);
        let month = if month.trim().is_empty() {
            current_local_year_month()
        } else {
            month.trim().to_owned()
        };
        self.studio.update(cx, |panel, cx| {
            prepare_board_credits_loading(
                &mut panel.board_credits,
                dim,
                &month,
            );
            cx.notify();
        });

        self.board_credits_generation =
            self.board_credits_generation.wrapping_add(1);
        let generation = self.board_credits_generation;
        let token_marker = token.clone();
        let auth_dim = to_auth_dim(dim);
        let month_req = month.clone();
        let client = AuthClient::from_env();
        self.board_credits_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-board",
            move || BoardCreditsFetchResult {
                balance: client.credits_balance(&token),
                consumption: client
                    .credits_consumption_stats(&token, auth_dim, "", ""),
                usage_by_type: client.credits_usage_by_type(&token, true),
                checkin_records: client
                    .credits_checkin_records(&token, &month_req),
                ledger: client.credits_ledger(&token, 1, BOARD_PAGE_SIZE),
                model_calls: client.model_calls(&token, 1, BOARD_PAGE_SIZE),
            },
            |failure| BoardCreditsFetchResult::failed(&failure),
            move |app, bundle, cx| {
                let current_mode = app.current_billing_mode(cx);
                let current_token = app.current_billing_token(cx);
                if !current_mode.supports_full_billing()
                    || !should_apply_billing_update(
                        generation,
                        app.board_credits_generation,
                        &token_marker,
                        current_token.as_deref(),
                    )
                {
                    return;
                }
                app.studio.update(cx, |panel, cx| {
                    apply_board_credits_bundle(panel, dim, &month, bundle);
                    cx.notify();
                });
            },
        ) {
            self.board_credits_task = Some(task);
        }
    }

    /// Fetches per-turn cloud credit attribution (`GET /credits/usageByTurn`)
    /// for one tracked `turn_id` under [`flowy_studio::BillingMode::FlowyCloudJwt`].
    pub(in crate::app) fn fetch_turn_usage(
        &mut self,
        turn_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let turn_id = turn_id.trim().to_owned();
        if turn_id.is_empty() || turn_id.len() > flowy_auth::MAX_TURN_ID_LEN {
            return;
        }
        let mode = self.sync_billing_mode(cx);
        if !mode.supports_full_billing() {
            return;
        }
        let Some(token) = self.current_billing_token(cx) else {
            return;
        };
        if self
            .studio
            .read(cx)
            .board_credits
            .turn_usage_loading
            .contains(&turn_id)
        {
            return;
        }
        self.studio.update(cx, |panel, cx| {
            panel
                .board_credits
                .turn_usage_loading
                .insert(turn_id.clone());
            panel.board_credits.turn_usage_errors.remove(&turn_id);
            cx.notify();
        });
        let generation = self.turn_usage_generation;
        let token_marker = token.clone();
        let req_turn_id = turn_id.clone();
        let client = AuthClient::from_env();
        let key_turn_id = turn_id.clone();
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-turn",
            move || client.credits_usage_by_turn(&token, &req_turn_id),
            |failure| Err(AuthError::Server(failure.to_string())),
            move |app, result, cx| {
                let current_mode = app.current_billing_mode(cx);
                let current_token = app.current_billing_token(cx);
                if !current_mode.supports_full_billing()
                    || !should_apply_billing_update(
                        generation,
                        app.turn_usage_generation,
                        &token_marker,
                        current_token.as_deref(),
                    )
                {
                    return;
                }
                app.turn_usage_tasks.remove(&key_turn_id);
                app.studio.update(cx, |panel, cx| {
                    panel.board_credits.turn_usage_loading.remove(&key_turn_id);
                    match result {
                        Ok(usage) => {
                            panel
                                .board_credits
                                .turn_usage_errors
                                .remove(&key_turn_id);
                            panel.board_credits.turn_usage.insert(
                                key_turn_id.clone(),
                                map_turn_usage(usage),
                            );
                        }
                        Err(_) => {
                            panel
                                .board_credits
                                .turn_usage_errors
                                .insert(key_turn_id.clone());
                        }
                    }
                    cx.notify();
                });
            },
        ) {
            self.turn_usage_tasks.insert(turn_id, task);
        }
    }

    /// Poll the balance every ten minutes while a balance-capable session exists.
    pub(in crate::app) fn start_credits_poll(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        self.credits_poll = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(600))
                    .await;
                if weak
                    .update(cx, |app, cx| {
                        if app.current_billing_mode(cx).supports_balance() {
                            app.refresh_credits(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
}

struct BoardCreditsFetchResult {
    balance: Result<i64, AuthError>,
    consumption: Result<flowy_auth::CreditConsumptionStats, AuthError>,
    usage_by_type: Result<flowy_auth::CreditUsageByType, AuthError>,
    checkin_records: Result<flowy_auth::DailyCheckinRecords, AuthError>,
    ledger: Result<flowy_auth::CreditLedgerPage, AuthError>,
    model_calls: Result<flowy_auth::ModelCallsPage, AuthError>,
}

impl BoardCreditsFetchResult {
    fn failed(failure: &WorkerFailure) -> Self {
        let message = failure.to_string();
        Self {
            balance: Err(AuthError::Server(message.clone())),
            consumption: Err(AuthError::Server(message.clone())),
            usage_by_type: Err(AuthError::Server(message.clone())),
            checkin_records: Err(AuthError::Server(message.clone())),
            ledger: Err(AuthError::Server(message.clone())),
            model_calls: Err(AuthError::Server(message)),
        }
    }
}

const fn to_auth_dim(
    dim: flowy_studio::ConsumptionDim,
) -> flowy_auth::ConsumptionDim {
    match dim {
        flowy_studio::ConsumptionDim::Day => flowy_auth::ConsumptionDim::Day,
        flowy_studio::ConsumptionDim::Week => flowy_auth::ConsumptionDim::Week,
        flowy_studio::ConsumptionDim::Month => {
            flowy_auth::ConsumptionDim::Month
        }
    }
}

fn apply_remote_result<T, U>(
    slot: &mut flowy_studio::RemoteLoadState<U>,
    result: Result<T, AuthError>,
    map: impl FnOnce(T) -> U,
) {
    match result {
        Ok(value) => *slot = flowy_studio::RemoteLoadState::Ready(map(value)),
        Err(_) => {
            if !slot.is_ready() {
                *slot = flowy_studio::RemoteLoadState::Error;
            }
        }
    }
}

fn prepare_board_credits_loading(
    snap: &mut flowy_studio::BoardCreditsSnapshot,
    dim: flowy_studio::ConsumptionDim,
    month: &str,
) {
    // Starting a new board credits fetch cancels any prior in-flight request;
    // reset other consumption dimensions stuck in `Loading` back to `Idle` so
    // preempted tabs (e.g. Day -> Week) are never stranded showing a spinner.
    for other_dim in [
        flowy_studio::ConsumptionDim::Day,
        flowy_studio::ConsumptionDim::Week,
        flowy_studio::ConsumptionDim::Month,
    ] {
        if other_dim != dim
            && matches!(
                snap.consumption_for(other_dim),
                flowy_studio::RemoteLoadState::Loading
            )
        {
            snap.set_consumption(
                other_dim,
                flowy_studio::RemoteLoadState::Idle,
            );
        }
    }
    if matches!(
        snap.balance,
        flowy_studio::CreditsViewState::Unavailable
            | flowy_studio::CreditsViewState::Error
    ) {
        snap.balance = flowy_studio::CreditsViewState::Loading;
    }
    if !snap.consumption_for(dim).is_ready() {
        snap.set_consumption(dim, flowy_studio::RemoteLoadState::Loading);
    }
    if !snap.usage_by_type.is_ready() {
        snap.usage_by_type = flowy_studio::RemoteLoadState::Loading;
    }
    let month_changed = snap.checkin_month != month;
    if month_changed || !snap.checkin_days.is_ready() {
        month.clone_into(&mut snap.checkin_month);
        snap.checkin_days = flowy_studio::RemoteLoadState::Loading;
    }
    if !snap.ledger.is_ready() {
        snap.ledger = flowy_studio::RemoteLoadState::Loading;
    }
    if !snap.model_calls.is_ready() {
        snap.model_calls = flowy_studio::RemoteLoadState::Loading;
    }
}

fn apply_board_credits_bundle(
    panel: &mut flowy_studio::StudioPanel,
    dim: flowy_studio::ConsumptionDim,
    month: &str,
    bundle: BoardCreditsFetchResult,
) {
    apply_board_credits_bundle_to_state(
        &mut panel.credits,
        &mut panel.board_credits,
        dim,
        month,
        bundle,
    );
}

fn apply_board_credits_bundle_to_state(
    panel_credits: &mut flowy_studio::CreditsViewState,
    snap: &mut flowy_studio::BoardCreditsSnapshot,
    dim: flowy_studio::ConsumptionDim,
    month: &str,
    bundle: BoardCreditsFetchResult,
) {
    match bundle.balance {
        Ok(balance) => {
            let state = credits_state_from_balance(balance);
            *panel_credits = state.clone();
            snap.balance = state;
        }
        Err(_) => {
            if matches!(
                panel_credits,
                flowy_studio::CreditsViewState::Ready { .. }
            ) {
                snap.balance = panel_credits.clone();
            } else if matches!(
                snap.balance,
                flowy_studio::CreditsViewState::Ready { .. }
            ) {
                *panel_credits = snap.balance.clone();
            } else {
                *panel_credits = flowy_studio::CreditsViewState::Error;
                snap.balance = flowy_studio::CreditsViewState::Error;
            }
        }
    }
    let mut consumption_slot = snap.consumption_for(dim).clone();
    apply_remote_result(&mut consumption_slot, bundle.consumption, |stats| {
        map_consumption_stats(dim, stats)
    });
    snap.set_consumption(dim, consumption_slot);
    apply_remote_result(
        &mut snap.usage_by_type,
        bundle.usage_by_type,
        map_usage_by_type,
    );
    match bundle.checkin_records {
        Ok(records) => {
            snap.checkin_month = if records.month.is_empty() {
                month.to_owned()
            } else {
                records.month
            };
            snap.total_checkin_days = Some(records.total_check_in_days);
            snap.checkin_days = flowy_studio::RemoteLoadState::Ready(
                records
                    .list
                    .into_iter()
                    .map(|item| flowy_studio::CheckinDayEntry {
                        date: item.date,
                        day: item.day,
                        day_key: item.day_key,
                        check_in_at: item.check_in_at,
                        granted_points: item.granted_points,
                    })
                    .collect(),
            );
        }
        Err(_) => {
            if !snap.checkin_days.is_ready() {
                snap.checkin_days = flowy_studio::RemoteLoadState::Error;
            }
        }
    }
    apply_remote_result(&mut snap.ledger, bundle.ledger, map_ledger_page);
    apply_remote_result(
        &mut snap.model_calls,
        bundle.model_calls,
        map_model_calls_page,
    );
}

fn map_consumption_stats(
    dim: flowy_studio::ConsumptionDim,
    stats: flowy_auth::CreditConsumptionStats,
) -> flowy_studio::ConsumptionSeries {
    flowy_studio::ConsumptionSeries {
        dim,
        start_time: stats.start_time,
        end_time: stats.end_time,
        total: stats.total,
        points: stats
            .list
            .into_iter()
            .map(|p| flowy_studio::ConsumptionPoint {
                bucket: p.bucket,
                consumed: p.consumed,
            })
            .collect(),
    }
}

fn map_usage_type_item(
    item: flowy_auth::CreditUsageTypeItem,
) -> flowy_studio::UsageTypeSummary {
    flowy_studio::UsageTypeSummary {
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
            .map(|b| flowy_studio::UsageBucketSummary {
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

fn map_usage_by_type(
    usage: flowy_auth::CreditUsageByType,
) -> flowy_studio::UsageByTypeSnapshot {
    let partitioned = flowy_auth::spendable_usage_items(&usage.list);
    flowy_studio::UsageByTypeSnapshot {
        server_time: usage.server_time,
        include_team_seat: usage.include_team_seat,
        balance: usage.balance,
        spendable: partitioned
            .spendable
            .into_iter()
            .map(map_usage_type_item)
            .collect(),
        expired_audit: partitioned
            .expired_audit
            .into_iter()
            .map(map_usage_type_item)
            .collect(),
        expired_bucket_count: partitioned.expired_bucket_count,
        expired_used_total: partitioned.expired_used_total,
        expired_forfeited_total: partitioned.expired_forfeited_total,
    }
}

fn map_ledger_page(
    page: flowy_auth::CreditLedgerPage,
) -> flowy_studio::LedgerSnapshot {
    flowy_studio::LedgerSnapshot {
        balance: page.balance,
        total: page.total,
        entries: page
            .list
            .into_iter()
            .map(|item| flowy_studio::LedgerEntry {
                id: item.id,
                delta: item.delta,
                reason: item.reason,
                explanation: item.explanation,
                explanation_en: item.explanation_en,
                explanation_ja: item.explanation_ja,
                occurred_at: item.occurred_at,
                expire_at: item.expire_at,
            })
            .collect(),
    }
}

fn map_model_calls_page(
    page: flowy_auth::ModelCallsPage,
) -> flowy_studio::ModelCallsSnapshot {
    flowy_studio::ModelCallsSnapshot {
        total: page.total,
        entries: page
            .list
            .into_iter()
            .map(|item| flowy_studio::ModelCallEntry {
                chat_id: item.chat_id,
                model_name: item.model_name,
                channel_model_id: item.channel_model_id,
                prompt_tokens: item.prompt_tokens,
                completion_tokens: item.completion_tokens,
                cache_tokens: item.cache_tokens,
                credit_consumed: item.credit_consumed,
                created_at: item.created_at,
            })
            .collect(),
    }
}

fn map_turn_usage(
    usage: flowy_auth::TurnCreditUsage,
) -> flowy_studio::TurnCreditsUsage {
    flowy_studio::TurnCreditsUsage {
        turn_id: usage.turn_id,
        session_id: usage.session_id,
        call_count: usage.call_count,
        credits_consumed: usage.credits_consumed,
        calls: usage
            .calls
            .into_iter()
            .map(|call| flowy_studio::TurnCallEntry {
                chat_id: call.chat_id,
                model_name: call.model_name,
                channel_model_id: call.channel_model_id,
                prompt_tokens: call.prompt_tokens,
                completion_tokens: call.completion_tokens,
                cache_tokens: call.cache_tokens,
                credit_consumed: call.credit_consumed,
                call_status: call.call_status,
                created_at: call.created_at,
            })
            .collect(),
    }
}

/// Maps the cloud's signed balance onto the display state. Negative values
/// are clamped to zero and values above `u64::MAX` saturate.
pub(in crate::app) fn credits_state_from_balance(
    balance: i64,
) -> flowy_studio::CreditsViewState {
    let total = u64::try_from(balance.max(0)).unwrap_or(u64::MAX);
    flowy_studio::CreditsViewState::Ready {
        total,
        free: None,
        daily: None,
    }
}

#[cfg(test)]
mod cloud_config_tests {
    use super::*;
    use crate::session::Session;
    use flowy_studio::{
        AutoCheckinState, BillingMode, CreditsViewState, RemoteLoadState,
    };

    fn session(token: &str) -> Session {
        Session {
            access_token: token.into(),
            email: "ada@example.com".into(),
            display_name: "Ada".into(),
            user_id: Some(7),
        }
    }

    #[test]
    fn selected_cloud_model_sets_fixed_provider_and_account_credential() {
        let model = flowy_agent::CatalogModel {
            id: "selected-model".into(),
            endpoint: "https://example.com/claw/v1".into(),
            ..Default::default()
        };
        let config = super::cloud_model_config(
            flowy_agent::Model::Standard,
            &model,
            "account-token",
        );
        assert_eq!(config.provider, "flowy");
        assert_eq!(config.model, "selected-model");
        assert_eq!(config.base_url, "https://example.com/claw/v1");
        assert_eq!(config.api_key.as_deref(), Some("account-token"));
        assert_eq!(config.supports_vision, Some(true));
        assert!(
            !super::cloud_model_config(
                flowy_agent::Model::Standard,
                &model,
                " ",
            )
            .uses_live()
        );
        let text_only_model = flowy_agent::CatalogModel {
            supports_vision: Some(false),
            ..model
        };
        let text_only_cfg = super::cloud_model_config(
            flowy_agent::Model::Standard,
            &text_only_model,
            "account-token",
        );
        assert_eq!(text_only_cfg.supports_vision, Some(false));
    }

    #[test]
    fn detects_all_four_honest_billing_modes_and_scopes_tokens() {
        let flowy_disconnected = FlowyApp::disconnected_config();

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
        let flowy_disconnected = FlowyApp::disconnected_config();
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
        use flowy_studio::{
            BoardCreditsSnapshot, ConsumptionDim, ConsumptionSeries,
        };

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
        let failed_bundle = BoardCreditsFetchResult {
            balance: Err(AuthError::Transport),
            consumption: Err(AuthError::Transport),
            usage_by_type: Err(AuthError::Transport),
            checkin_records: Err(AuthError::Transport),
            ledger: Err(AuthError::Transport),
            model_calls: Err(AuthError::Transport),
        };
        apply_board_credits_bundle_to_state(
            &mut panel_credits,
            &mut snap,
            ConsumptionDim::Week,
            "2026-12",
            failed_bundle,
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
        let failed_bundle_2 = BoardCreditsFetchResult {
            balance: Err(AuthError::Transport),
            consumption: Err(AuthError::Transport),
            usage_by_type: Err(AuthError::Transport),
            checkin_records: Err(AuthError::Transport),
            ledger: Err(AuthError::Transport),
            model_calls: Err(AuthError::Transport),
        };
        apply_board_credits_bundle_to_state(
            &mut unconfirmed_credits,
            &mut fresh_snap,
            ConsumptionDim::Day,
            "2026-12",
            failed_bundle_2,
        );
        assert_eq!(unconfirmed_credits, CreditsViewState::Error);
        assert_eq!(fresh_snap.balance, CreditsViewState::Error);
    }

    #[gpui::test]
    fn cloud_sync_workers_unblock_loading_states_on_thread_spawn_failure(
        cx: &gpui::TestAppContext,
    ) {
        use crate::app::Screen;
        use crate::app::test_support::{open_sized_app, test_root};
        use flowy_studio::{AutoCheckinState, ConsumptionDim};

        let root = test_root("cloud-sync-spawn-fail");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.auth.session =
                Some(session("eyJhbGciOiJIUzI1NiJ9.payload.sig"));
            app.studio.update(cx, |panel, cx| {
                panel.prepare_for_sign_out(FlowyApp::disconnected_config(), cx);
            });
            assert_eq!(app.sync_billing_mode(cx), BillingMode::FlowyCloudJwt);

            // 1. refresh_models
            {
                let _guard = background_worker::fail_next_thread_spawn();
                app.refresh_models(cx);
            }
            assert!(!app.catalog_loading);
            assert!(!app.studio.read(cx).catalog_loading);
            assert!(app.catalog_task.is_none());
            assert_eq!(app.notice, Some("auth.unknown"));

            // 2. refresh_credits
            {
                let _guard = background_worker::fail_next_thread_spawn();
                app.refresh_credits(cx);
            }
            assert_eq!(app.studio.read(cx).credits, CreditsViewState::Error);
            assert_eq!(
                app.studio.read(cx).board_credits.balance,
                CreditsViewState::Error
            );
            assert!(app.credits_task.is_none());

            // 3. trigger_daily_checkin
            {
                let _guard = background_worker::fail_next_thread_spawn();
                app.trigger_daily_checkin(false, cx);
            }
            assert_eq!(
                app.studio.read(cx).board_credits.checkin_state,
                AutoCheckinState::Failed
            );
            assert!(app.checkin_task.is_none());

            // 4. refresh_board_credits (mark today's check-in completed so only
            //    the board fetch worker runs and consumes the spawn failure)
            app.checkin_completed_day = Some(current_local_day_key());
            app.studio.update(cx, |panel, _| {
                panel.board_credits.checkin_state =
                    AutoCheckinState::Completed {
                        credits_granted: 0,
                        checked_at: None,
                        already_checked: true,
                    };
            });
            {
                let _guard = background_worker::fail_next_thread_spawn();
                app.refresh_board_credits(
                    ConsumptionDim::Day,
                    "2026-12".into(),
                    cx,
                );
            }
            assert_eq!(
                app.studio.read(cx).board_credits.consumption_day,
                RemoteLoadState::Error
            );
            assert!(app.board_credits_task.is_none());

            // 5. fetch_turn_usage
            {
                let _guard = background_worker::fail_next_thread_spawn();
                app.fetch_turn_usage("turn-spawn-fail".into(), cx);
            }
            assert!(
                !app.studio
                    .read(cx)
                    .board_credits
                    .turn_usage_loading
                    .contains("turn-spawn-fail")
            );
            assert!(
                app.studio
                    .read(cx)
                    .board_credits
                    .turn_usage_errors
                    .contains("turn-spawn-fail")
            );
            assert!(!app.turn_usage_tasks.contains_key("turn-spawn-fail"));
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
