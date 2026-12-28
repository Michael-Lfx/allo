//! Cloud model catalog refresh, tier resolution, credential/billing-mode
//! classification, and entitlement routing on [`CloudSyncRuntime`].

use flowy_agent::{
    AgentHandle, CLOUD_TIERS, CatalogModel, CredentialRefVersion, LlmConfig,
    Model, Plan, ServiceRouteDescriptor, TierResolution, is_locked,
    is_trusted_flowy_origin, resolve_tier, supports_vision,
};
use flowy_auth::{AuthClient, AuthError};
use flowy_studio::{BillingMode, TierView};
use gpui::Context;

use super::{CloudSyncEvent, CloudSyncRuntime};
use crate::app::runtime::{background_worker, local_engine};
use crate::session::Session;

const FLOWY_API_KEY_PREFIX: &str = "flowy-";
const FLOWY_USER_KEY_PREFIX: &str = "sk-";

/// Narrow host snapshot passed into cloud tier selection entrypoints.
#[derive(Clone, Copy)]
pub(in crate::app) struct CatalogSelectionInput<'a> {
    pub(in crate::app) session: Option<&'a Session>,
    pub(in crate::app) agent: &'a AgentHandle,
    pub(in crate::app) models: &'a [CatalogModel],
    pub(in crate::app) selected_model: Model,
}

/// Narrow host snapshot passed into cloud model catalog refresh entrypoints.
#[derive(Clone, Copy)]
pub(in crate::app) struct CatalogRefreshInput<'a> {
    pub(in crate::app) session: Option<&'a Session>,
    pub(in crate::app) agent_busy: bool,
    pub(in crate::app) was_cloud_ready: bool,
    pub(in crate::app) current_model_account: &'a str,
}

/// Disconnected placeholder LLM configuration used when signed out or before a
/// cloud tier has been applied.
pub(in crate::app) fn disconnected_config() -> LlmConfig {
    LlmConfig {
        api_key: None,
        base_url: String::new(),
        model: String::new(),
        provider: "flowy".into(),
        ..LlmConfig::default()
    }
}

/// Builds a live Flowy cloud [`LlmConfig`] from one resolved [`CatalogModel`]
/// and account credential.
fn cloud_model_config(
    tier: Model,
    model: &CatalogModel,
    token: &str,
) -> LlmConfig {
    LlmConfig {
        api_key: (!token.trim().is_empty()).then(|| token.to_owned()),
        base_url: model.endpoint.clone(),
        model: model.id.clone(),
        provider: "flowy".into(),
        context_window: model.context_window,
        max_tokens: model.max_tokens,
        supports_vision: Some(supports_vision(tier, Some(model))),
    }
}

/// Builds a non-secret canonical [`ServiceRouteDescriptor`] for a cloud / BYOK
/// LLM configuration bound to `session` and `issuer_base_url`.
#[must_use]
pub(in crate::app) fn build_cloud_service_route(
    session: &Session,
    config: &LlmConfig,
    issuer_base_url: &str,
) -> ServiceRouteDescriptor {
    let mode = detect_billing_mode_with_origin(
        Some(session),
        Some(config),
        Some(issuer_base_url),
    );
    let verified_subject = session.user_id.map(|id| format!("uid:{id}"));
    match mode {
        BillingMode::FlowyCloudJwt => ServiceRouteDescriptor {
            channel: "flowy_cloud".to_owned(),
            issuer: issuer_base_url.to_owned(),
            service: config.provider.clone(),
            endpoint: config.base_url.clone(),
            verified_subject,
            billing_identity: "flowy_cloud_jwt".to_owned(),
            credential_ref_version: None,
        },
        BillingMode::FlowyApiKey => ServiceRouteDescriptor {
            channel: "flowy_cloud".to_owned(),
            issuer: issuer_base_url.to_owned(),
            service: config.provider.clone(),
            endpoint: config.base_url.clone(),
            verified_subject,
            billing_identity: "flowy_api_key".to_owned(),
            credential_ref_version: config
                .api_key
                .as_deref()
                .and_then(CredentialRefVersion::from_secret),
        },
        BillingMode::CustomThirdPartyKey { provider } => {
            ServiceRouteDescriptor {
                channel: "byok".to_owned(),
                issuer: issuer_base_url.to_owned(),
                service: config.provider.clone(),
                endpoint: config.base_url.clone(),
                verified_subject,
                billing_identity: format!("byok:{provider}"),
                credential_ref_version: config
                    .api_key
                    .as_deref()
                    .and_then(CredentialRefVersion::from_secret),
            }
        }
        BillingMode::SignedOut => ServiceRouteDescriptor {
            channel: "flowy_cloud".to_owned(),
            issuer: issuer_base_url.to_owned(),
            service: config.provider.clone(),
            endpoint: config.base_url.clone(),
            verified_subject: None,
            billing_identity: "signed_out".to_owned(),
            credential_ref_version: None,
        },
    }
}

/// Maps an authoritative cloud entitlement level (`effectiveModelTier`) onto
/// the corresponding [`Plan`].
const fn plan_for_effective_tier(tier: u8) -> Plan {
    Plan::from_effective_tier(tier)
}

/// Normalizes a persisted tier selection onto a cloud tier, falling back to
/// [`Model::Lite`] when a non-cloud tier was saved.
const fn normalize_cloud_tier(tier: Model) -> Model {
    if tier.is_cloud() { tier } else { Model::Lite }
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

fn is_flowy_session_api_key(token: &str) -> bool {
    token.starts_with(FLOWY_API_KEY_PREFIX)
        || token.starts_with(FLOWY_USER_KEY_PREFIX)
}

fn active_llm_flowy_api_key<'a>(
    active_llm: Option<&'a LlmConfig>,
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
        && is_trusted_flowy_origin(&llm.base_url, configured_api_base)
    {
        return Some(key);
    }
    None
}

/// Honest 4-tier billing mode detection from auth session and active LLM config.
pub(in crate::app) fn detect_billing_mode(
    session: Option<&Session>,
    active_llm: Option<&LlmConfig>,
) -> BillingMode {
    let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
    detect_billing_mode_with_origin(
        session,
        active_llm,
        configured_api_base.as_deref(),
    )
}

pub(in crate::app) fn detect_billing_mode_with_origin(
    session: Option<&Session>,
    active_llm: Option<&LlmConfig>,
    configured_api_base: Option<&str>,
) -> BillingMode {
    if active_llm_flowy_api_key(active_llm, configured_api_base).is_some() {
        return BillingMode::FlowyApiKey;
    }
    if let Some(llm) = active_llm
        && llm.uses_live()
    {
        let provider = llm.provider.trim();
        let is_third_party =
            !provider.is_empty() && provider != "flowy" && provider != "mock";
        if is_third_party {
            return BillingMode::CustomThirdPartyKey {
                provider: provider.to_owned(),
            };
        }
    }
    if let Some(token) = session
        .map(|s| s.access_token.trim())
        .filter(|token| !token.is_empty())
    {
        return if is_flowy_session_api_key(token) {
            BillingMode::FlowyApiKey
        } else {
            BillingMode::FlowyCloudJwt
        };
    }
    BillingMode::SignedOut
}

/// Resolves the credential eligible for Flowy billing endpoints under the
/// detected [`BillingMode`]. Returns `None` for BYOK and signed-out states.
pub(in crate::app) fn billing_token(
    session: Option<&Session>,
    active_llm: Option<&LlmConfig>,
) -> Option<String> {
    let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
    billing_token_with_origin(
        session,
        active_llm,
        configured_api_base.as_deref(),
    )
}

pub(in crate::app) fn billing_token_with_origin(
    session: Option<&Session>,
    active_llm: Option<&LlmConfig>,
    configured_api_base: Option<&str>,
) -> Option<String> {
    match detect_billing_mode_with_origin(
        session,
        active_llm,
        configured_api_base,
    ) {
        BillingMode::FlowyCloudJwt => session
            .map(|s| s.access_token.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
        BillingMode::FlowyApiKey => {
            active_llm_flowy_api_key(active_llm, configured_api_base)
                .or_else(|| {
                    session
                        .map(|s| s.access_token.trim())
                        .filter(|t| is_flowy_session_api_key(t))
                })
                .map(str::to_owned)
        }
        BillingMode::CustomThirdPartyKey { .. } | BillingMode::SignedOut => {
            None
        }
    }
}

impl CloudSyncRuntime {
    /// Current user plan derived from `effective_tier`.
    pub(in crate::app) const fn current_plan(&self) -> Plan {
        plan_for_effective_tier(self.effective_tier())
    }

    /// Builds the three tier rows from the current catalog and entitlement,
    /// plus the developer local-engine row when that surface is enabled.
    /// Raw model ids stay in this layer; the menu only receives display data.
    pub(in crate::app) fn tier_views(
        &self,
        models: &[CatalogModel],
        selected_model: Model,
    ) -> Vec<TierView> {
        let effective_tier = self.effective_tier();
        let dev_row = local_engine::dev_surface_enabled().then(|| {
            local_engine::dev_tier_view(selected_model == Model::Local)
        });
        CLOUD_TIERS
            .iter()
            .map(|spec| {
                let resolved =
                    match resolve_tier(spec.tier, models, effective_tier) {
                        TierResolution::Available(model) => Some(model),
                        TierResolution::Unavailable => None,
                    };
                let unavailable = resolved.is_none();
                let locked = is_locked(spec.tier, effective_tier, resolved);
                TierView {
                    tier: spec.tier,
                    pro_badge: spec.pro_badge,
                    locked,
                    unavailable,
                    selected: selected_model == spec.tier,
                    ..TierView::blank()
                }
            })
            .chain(dev_row)
            .collect()
    }

    /// Applies one cloud tier. This is the single place that turns a tier into
    /// an agent configuration; every entry (menu, boot, catalog refresh) goes
    /// through it.
    pub(in crate::app) fn select_tier(
        &mut self,
        tier: Model,
        input: &CatalogSelectionInput<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        let ((), events) = self.with_sync_events(|rt| {
            if !tier.is_cloud() {
                // Flex BYOK is deferred; keep the option documented but inert.
                rt.emit_or_collect(
                    CloudSyncEvent::Notice("notice.model_unavailable"),
                    cx,
                );
                return;
            }
            if rt.catalog_loading() {
                return;
            }
            let Some(session) = input.session else {
                return;
            };
            if session.access_token.trim().is_empty()
                || input.agent.turn_status().is_busy()
            {
                return;
            }
            let TierResolution::Available(model) =
                resolve_tier(tier, input.models, rt.effective_tier)
            else {
                // Never move the selected tier onto a model that cannot be
                // routed: the chip would claim a tier the agent is not using.
                let views = rt.tier_views(input.models, input.selected_model);
                rt.emit_or_collect(
                    CloudSyncEvent::PublishTiers {
                        views,
                        plan: rt.current_plan(),
                        model: input.selected_model,
                    },
                    cx,
                );
                rt.emit_or_collect(
                    CloudSyncEvent::Notice("notice.model_unavailable"),
                    cx,
                );
                return;
            };
            if is_locked(tier, rt.effective_tier, Some(model)) {
                // Keep the current route; the locked row is a discovery surface.
                let views = rt.tier_views(input.models, input.selected_model);
                rt.emit_or_collect(
                    CloudSyncEvent::PublishTiers {
                        views,
                        plan: rt.current_plan(),
                        model: input.selected_model,
                    },
                    cx,
                );
                rt.emit_or_collect(
                    CloudSyncEvent::Notice("notice.upgrade_later"),
                    cx,
                );
                return;
            }
            let config = cloud_model_config(tier, model, &session.access_token);
            let issuer_base = rt.auth_client().config().effective_base_url();
            let route =
                build_cloud_service_route(session, &config, &issuer_base);
            match input.agent.apply_config_with_route(config, Some(route)) {
                Ok(()) => {
                    rt.applied_tier = Some(tier);
                    let views = rt.tier_views(input.models, tier);
                    rt.emit_or_collect(
                        CloudSyncEvent::TierApplied {
                            tier,
                            model_id: model.id.clone(),
                            views,
                            plan: rt.current_plan(),
                        },
                        cx,
                    );
                }
                Err(key) => {
                    rt.applied_tier = None;
                    let views =
                        rt.tier_views(input.models, input.selected_model);
                    rt.emit_or_collect(
                        CloudSyncEvent::TierApplyFailed {
                            notice: key,
                            views,
                            plan: rt.current_plan(),
                            model: input.selected_model,
                        },
                        cx,
                    );
                }
            }
        });
        events
    }

    /// Normalizes the saved tier selection onto a cloud tier and applies it.
    pub(in crate::app) fn apply_selected_tier(
        &mut self,
        input: &CatalogSelectionInput<'_>,
        cx: &mut Context<'_, Self>,
    ) -> (Model, Vec<CloudSyncEvent>) {
        let tier = normalize_cloud_tier(input.selected_model);
        let normalized = CatalogSelectionInput {
            selected_model: tier,
            ..*input
        };
        let events = self.select_tier(tier, &normalized, cx);
        (tier, events)
    }

    /// Fetches the signed-in account's available cloud models and entitlement
    /// tier on a background OS worker.
    pub(in crate::app) fn refresh_models(
        &mut self,
        input: &CatalogRefreshInput<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        let ((), events) = self.with_sync_events(|rt| {
            let signed_in = input.session.is_some();
            if !catalog_refresh_allowed(
                rt.catalog_loading,
                signed_in,
                input.agent_busy,
            ) {
                tracing::debug!(
                    target: "flowy.boot",
                    stage = "CloudSyncRuntime::refresh_models",
                    loading = rt.catalog_loading,
                    signed_in,
                    busy = input.agent_busy,
                    "skip"
                );
                return;
            }
            let Some(session) = input.session else {
                return;
            };
            tracing::debug!(
                target: "flowy.boot",
                stage = "CloudSyncRuntime::refresh_models",
                "fetch available_models"
            );
            let client = AuthClient::from_env();
            let account = session.user_id.map(|id| {
                format!("{}:{id}", client.config().effective_base_url())
            });
            rt.catalog_loading = true;
            let was_ready = input.was_cloud_ready;
            let account_changed = account.is_some()
                && account.as_deref() != Some(input.current_model_account);
            if account_changed {
                rt.effective_tier = 0;
                rt.applied_tier = None;
            }
            rt.emit_or_collect(
                CloudSyncEvent::CatalogRefreshStarted { account_changed },
                cx,
            );
            rt.catalog_generation = rt.catalog_generation.wrapping_add(1);
            let generation = rt.catalog_generation;
            let token = session.access_token.clone();
            let expected_token = token.clone();
            rt.catalog_task = None;
            if let Some(task) = background_worker::spawn_one_shot(
                rt,
                cx,
                "flowy-models",
                move || client.available_models(&token),
                |failure| Err(AuthError::Server(failure.to_string())),
                move |rt, result, cx| {
                    if generation != rt.catalog_generation() {
                        return;
                    }
                    rt.catalog_loading = false;
                    match result {
                        Ok(result) => {
                            // `effectiveModelTier` is the server's authoritative
                            // entitlement: it covers unexpired personal plans
                            // and team seats. `currentPlan` is display-only.
                            // Committed onto `rt.effective_tier` only after
                            // host session-token fencing passes in `panel_sync`.
                            let effective_tier = u8::try_from(
                                result.effective_model_tier.max(0),
                            )
                            .unwrap_or(0)
                            .min(2);
                            let plan = plan_for_effective_tier(effective_tier);
                            let models = result
                                .cloud
                                .into_iter()
                                .map(|m| CatalogModel {
                                    id: m.id,
                                    name: m.name,
                                    endpoint: m.endpoint,
                                    context_window: m.context_window,
                                    max_tokens: m.max_tokens,
                                    credit_rate: m.credit_rate,
                                    min_tier_level: u8::try_from(
                                        m.min_tier_level,
                                    )
                                    .unwrap_or(u8::MAX),
                                    supports_vision: m.supports_vision,
                                })
                                .collect::<Vec<_>>();
                            rt.emit_or_collect(
                                CloudSyncEvent::CatalogLoaded {
                                    generation,
                                    expected_token,
                                    effective_tier,
                                    plan,
                                    models,
                                    model_account: account.unwrap_or_default(),
                                },
                                cx,
                            );
                        }
                        Err(AuthError::AuthRequired) => {
                            rt.emit_or_collect(
                                CloudSyncEvent::AuthRequired {
                                    generation,
                                    expected_token,
                                },
                                cx,
                            );
                        }
                        Err(error) => {
                            let keep_ready =
                                was_ready && rt.applied_tier().is_some();
                            rt.emit_or_collect(
                                CloudSyncEvent::CatalogRefreshFailed {
                                    generation,
                                    expected_token,
                                    keep_ready,
                                    notice: error.key(),
                                },
                                cx,
                            );
                        }
                    }
                    cx.notify();
                },
            ) {
                rt.catalog_task = Some(task);
            }
        });
        events
    }
}

#[cfg(test)]
mod tests {
    use super::{build_cloud_service_route, cloud_model_config};
    use crate::session::Session;
    use flowy_agent::RouteKeyError;

    #[test]
    fn build_cloud_service_route_is_non_secret_and_distinguishes_account_issuer_endpoint_and_key()
     {
        let model = flowy_agent::CatalogModel {
            id: "selected-model".into(),
            endpoint: "https://server.flowyaipc.com/claw/v1".into(),
            ..Default::default()
        };
        let session_a = Session {
            access_token: "sk-api-key-alpha".into(),
            email: "a@example.com".into(),
            display_name: "A".into(),
            user_id: Some(101),
        };
        let session_b = Session {
            user_id: Some(202),
            ..session_a.clone()
        };
        let session_key2 = Session {
            access_token: "sk-api-key-beta".into(),
            ..session_a.clone()
        };
        let session_unverified = Session {
            user_id: None,
            ..session_a.clone()
        };

        let cfg_a = cloud_model_config(
            flowy_agent::Model::Standard,
            &model,
            &session_a.access_token,
        );
        let cfg_key2 = cloud_model_config(
            flowy_agent::Model::Standard,
            &model,
            &session_key2.access_token,
        );

        let key_a = build_cloud_service_route(
            &session_a,
            &cfg_a,
            "https://server.flowyaipc.com",
        )
        .canonical_route_key()
        .expect("route key A");
        let key_b = build_cloud_service_route(
            &session_b,
            &cfg_a,
            "https://server.flowyaipc.com",
        )
        .canonical_route_key()
        .expect("route key B");
        let key_issuer = build_cloud_service_route(
            &session_a,
            &cfg_a,
            "https://staging.flowyaipc.com",
        )
        .canonical_route_key()
        .expect("route key issuer");
        let key_cred2 = build_cloud_service_route(
            &session_key2,
            &cfg_key2,
            "https://server.flowyaipc.com",
        )
        .canonical_route_key()
        .expect("route key cred2");

        assert_ne!(key_a, key_b);
        assert_ne!(key_a, key_issuer);
        assert_ne!(key_a, key_cred2);
        assert!(!key_a.contains("sk-api-key"));
        assert_eq!(
            build_cloud_service_route(
                &session_unverified,
                &cfg_a,
                "https://server.flowyaipc.com",
            )
            .canonical_route_key(),
            Err(RouteKeyError::UnverifiedSubject)
        );
    }

    #[test]
    fn selected_cloud_model_sets_fixed_provider_and_account_credential() {
        let model = flowy_agent::CatalogModel {
            id: "selected-model".into(),
            endpoint: "https://example.com/claw/v1".into(),
            ..Default::default()
        };
        let config = cloud_model_config(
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
            !cloud_model_config(flowy_agent::Model::Standard, &model, " ")
                .uses_live()
        );
        let text_only_model = flowy_agent::CatalogModel {
            supports_vision: Some(false),
            ..model
        };
        let text_only_cfg = cloud_model_config(
            flowy_agent::Model::Standard,
            &text_only_model,
            "account-token",
        );
        assert_eq!(text_only_cfg.supports_vision, Some(false));
    }
}
