//! Top-level router assembly: middleware stack + module route merges.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::DefaultBodyLimit;
use axum::http::Method;
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum::{Router, middleware};
use tower_http::cors::{Any, CorsLayer};

use nomifun_ai_agent::{agent_routes, eval_routes, remote_agent_routes};
use nomifun_assets::{AssetRouterState, asset_routes};
use nomifun_preset::preset_routes;
use nomifun_auth::{
    AuthRouterState, AuthState, InstanceOwnerState, TrustState, auth_middleware, auth_routes,
    csrf_middleware, require_instance_owner_middleware, require_local_trust_middleware,
    security_headers_middleware, trust_resolve_middleware,
};
use nomifun_channel::channel_routes;
#[cfg(feature = "runtime")]
use nomifun_companion::{companion_public_routes, companion_routes};
use nomifun_appearance::{appearance_public_routes, appearance_routes};
#[cfg(feature = "runtime")]
use nomifun_customer_service::customer_service_routes;
use nomifun_workshop::{workshop_public_routes, workshop_routes};
use nomifun_creation::creation_routes;
#[cfg(feature = "runtime")]
use nomifun_canvas::{video_canvas_public_routes, video_canvas_routes};
use nomifun_conversation::{conversation_ops_routes, conversation_routes};
#[cfg(feature = "cron")]
use nomifun_cron::cron_routes;
use nomifun_extension::{extension_routes, hub_routes, skill_icon_routes, skill_routes};
use nomifun_file::file_routes;
#[cfg(feature = "runtime")]
use nomifun_idmm::idmm_routes;
use nomifun_knowledge::knowledge_routes;
use nomifun_learning::learning_routes;
use nomifun_poi::poi_routes;
use nomifun_insights::insights_routes;
#[cfg(feature = "runtime")]
use nomifun_media::media_routes;
#[cfg(feature = "runtime")]
use nomifun_vimax::vimax_routes;
#[cfg(feature = "runtime")]
use nomifun_briefing::briefing_routes;
use nomifun_cloud::cloud_routes;
use nomifun_mcp::mcp_routes;
#[cfg(feature = "runtime")]
use nomifun_office::{office_proxy_routes, office_routes};
use nomifun_agent_execution::{agent_execution_routes, agent_execution_template_routes};
use nomifun_app_server::{AppServerRouterState, app_server_routes};
#[cfg(feature = "runtime")]
use nomifun_app_server::AgentRuntimeAdapter;
use nomifun_db::IPluginSnapshotRepository;
use nomifun_realtime::{UserEventEnvelope, WebSocketManager, WsHandlerState, ws_upgrade_handler};
#[cfg(feature = "runtime")]
use nomifun_requirement::requirement_routes;
use nomifun_shell::shell_routes;
use nomifun_system::{connection_test_routes, system_routes};
use nomifun_terminal::terminal_routes;
use nomifun_webhook::webhook_routes;
use nomifun_presentation::presentation_routes;

use nomifun_secret::secret_routes;

use crate::services::AppServices;

use super::computer_permissions::{
    computer_permission_status, open_permission_settings, request_computer_permission,
};
use super::health::{
    health_check, knowledge_global_status_handler, mcp_register_template_handler,
    register_knowledge_global_handler, register_knowledge_handler,
    unregister_knowledge_global_handler,
};
use super::model_failover::{ModelFailoverRouterState, model_failover_routes};
use super::state::{ModuleStates, build_module_states, build_ws_state};
use super::trace::with_access_log;

async fn forward_instance_events(
    mut receiver: tokio::sync::broadcast::Receiver<nomifun_api_types::WebSocketMessage<serde_json::Value>>,
    ws_manager: Arc<WebSocketManager>,
    authoritative_user_id: Arc<str>,
) {
    // Instance-bus lag drops events just like user-bus lag: the same
    // coalesced invalidation applies. Each bridge task owns its own
    // coalescer (they run on independent receivers), so a simultaneous lag
    // on both buses can at worst double the invalidation, which is idempotent.
    let resync = LagResyncCoalescer::new(ws_manager.clone(), RESYNC_COALESCE_INTERVAL);
    loop {
        match receiver.recv().await {
            Ok(event) => ws_manager.broadcast_to_user(&authoritative_user_id, event),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, audience = "instance", "realtime bridge lagged; continuing from newest event");
                resync.on_lag(skipped);
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

async fn forward_user_events(
    mut receiver: tokio::sync::broadcast::Receiver<UserEventEnvelope>,
    ws_manager: Arc<WebSocketManager>,
) {
    let resync = LagResyncCoalescer::new(ws_manager.clone(), RESYNC_COALESCE_INTERVAL);
    loop {
        match receiver.recv().await {
            Ok(envelope) => ws_manager.broadcast_to_user(&envelope.user_id, envelope.event),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, audience = "user", "realtime bridge lagged; continuing from newest event");
                // Tokio's lag error does not expose the discarded envelopes,
                // so their audiences cannot be reconstructed safely. The
                // invalidation contains no inventory data: every connection
                // can safely receive it and refresh its own authenticated
                // snapshot. Sending directly avoids the already-lagged bus.
                // Backward-compatible clients refresh on every inventory event;
                // marker-aware clients explicitly classify this as a resync.
                //
                // Coalesced (F61): a sustained burst of unrelated events (
                // terminal scrollback, agent step updates) produces repeated
                // lag errors; without coalescing every one became another
                // all-clients browser-inventory refetch. At most one resync per
                // interval is broadcast, with a guaranteed trailing resync
                // covering the last suppressed lag.
                resync.on_lag(skipped);
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// Minimum spacing between all-clients lag-resync invalidations (F61).
const RESYNC_COALESCE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Rate-limits the lag-resync invalidation broadcasts.
///
/// Leading edge: a lag outside the interval broadcasts immediately. Inside
/// the interval, skipped counts accumulate and exactly one trailing broadcast
/// is scheduled for the interval boundary, so no invalidation is ever lost —
/// clients that refetched on the previous resync still learn about events
/// dropped after it.
///
/// Each firing broadcasts TWO frames: the legacy
/// `browser.inventory.changed` invalidation (backward compat — older clients
/// only refresh browser inventory on it) and the generic
/// `sync.resync-required` marker every domain UI can consume.
#[derive(Clone)]
struct LagResyncCoalescer {
    ws_manager: Arc<WebSocketManager>,
    interval: std::time::Duration,
    state: Arc<std::sync::Mutex<ResyncCoalescerState>>,
}

struct ResyncCoalescerState {
    next_allowed: tokio::time::Instant,
    pending_skipped: u64,
    trailing_scheduled: bool,
}

impl LagResyncCoalescer {
    fn new(ws_manager: Arc<WebSocketManager>, interval: std::time::Duration) -> Self {
        Self {
            ws_manager,
            interval,
            state: Arc::new(std::sync::Mutex::new(ResyncCoalescerState {
                next_allowed: tokio::time::Instant::now(),
                pending_skipped: 0,
                trailing_scheduled: false,
            })),
        }
    }

    fn on_lag(&self, skipped: u64) {
        let now = tokio::time::Instant::now();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if now >= state.next_allowed && !state.trailing_scheduled {
            state.next_allowed = now + self.interval;
            drop(state);
            self.broadcast_resync(skipped);
            return;
        }
        state.pending_skipped = state.pending_skipped.saturating_add(skipped);
        if state.trailing_scheduled {
            return;
        }
        state.trailing_scheduled = true;
        let deadline = state.next_allowed;
        drop(state);
        let coalescer = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let skipped = {
                let mut state = coalescer
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.trailing_scheduled = false;
                state.next_allowed = tokio::time::Instant::now() + coalescer.interval;
                std::mem::take(&mut state.pending_skipped)
            };
            coalescer.broadcast_resync(skipped);
        });
    }

    /// One coalesced firing: legacy inventory invalidation first, then the
    /// generic resync marker, so old clients act on the first frame and
    /// marker-aware clients on the second.
    fn broadcast_resync(&self, skipped: u64) {
        self.ws_manager
            .broadcast_all(crate::browser_inventory_events::browser_inventory_resync_event(skipped));
        self.ws_manager
            .broadcast_all(nomifun_api_types::WebSocketMessage::new(
                "sync.resync-required",
                serde_json::json!({"scope": "all", "skipped": skipped}),
            ));
    }
}

/// Apply the two installation-control-plane gates in the only valid order:
/// authentication runs first and injects `CurrentUser`, then the owner gate
/// compares that stable id with the canonical installation owner.
fn protect_instance_owner(
    router: Router,
    auth_state: &AuthState,
    owner_state: &InstanceOwnerState,
) -> Router {
    router
        .route_layer(from_fn_with_state(
            owner_state.clone(),
            require_instance_owner_middleware,
        ))
        .route_layer(from_fn_with_state(auth_state.clone(), auth_middleware))
}

/// Create the application router with all routes and global middleware.
///
/// Middleware stack (outermost → innermost):
/// 1. Security response headers (X-Frame-Options, etc.)
/// 2. CSRF protection (Double Submit Cookie)
/// 3. Route handlers (auth routes + system routes + conversation routes + file routes + health check)
pub async fn create_router(services: &AppServices) -> Router {
    let boot = Instant::now();
    tracing::info!("startup: router assembly started");

    // Bridge event bus → WebSocket manager: forward all broadcast events
    // to connected WebSocket clients.
    let event_rx = services.event_bus.subscribe();
    let ws_manager = services.ws_manager.clone();
    tokio::spawn(forward_instance_events(
        event_rx,
        ws_manager,
        services.authoritative_user_id.clone(),
    ));

    // User-scoped events travel on a separate internal channel. Server-side
    // observers can subscribe without exposing those events to other users,
    // while this bridge delivers each envelope only to its authenticated owner.
    let user_event_rx = services.event_bus.subscribe_user();
    let ws_manager = services.ws_manager.clone();
    tokio::spawn(forward_user_events(user_event_rx, ws_manager));
    let wake_rx = services.event_bus.subscribe_user();
    let wake_pool = services.database.pool().clone();
    let wake_cloud = services.cloud_service.clone();
    let wake_user = services.authoritative_user_id.clone();
    tokio::spawn(async move {
        let mut wake_rx = wake_rx;
        let mut recent: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
        loop {
            let envelope = match wake_rx.recv().await {
                Ok(envelope) => envelope,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            if envelope.user_id != wake_user.as_ref() {
                continue;
            }
            let Some(kind) = nomifun_link::classify_wake_event(&envelope.event.name, &envelope.event.data) else {
                continue;
            };
            let Some(conversation_id) = envelope.event.data.get("conversation_id").and_then(|value| value.as_str()) else {
                continue;
            };
            let Some(host) = nomifun_link::current_host() else {
                continue;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0);
            let key = format!("{kind}:{conversation_id}");
            if recent.get(&key).is_some_and(|sent| now.saturating_sub(*sent) < 10_000) {
                continue;
            }
            recent.insert(key, now);
            let Ok(device_ids) = nomifun_link::list_wake_device_ids(&wake_pool).await else {
                continue;
            };
            let body = serde_json::json!({
                "v": 1,
                "kind": kind,
                "hostFingerprint": host.fingerprint,
                "conversationId": conversation_id,
                "sentAtMs": now,
            });
            for device_id in device_ids {
                wake_cloud.try_notify_link_wake(&device_id, body.clone()).await;
            }
        }
    });

    let (states, channel_components) = build_module_states(services).await;
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: module states built"
    );

    if let Some(lifecycle) = &states.conversation.session_lifecycle {
        if let Some(extractor) = lifecycle.proactive_extractor() {
            let conv = states.conversation.service.clone();
            let message_counts = std::sync::Arc::new(move |session_id: String| {
                let svc = conv.clone();
                Box::pin(async move { svc.extraction_message_count(&session_id).await })
                    as std::pin::Pin<
                        Box<dyn std::future::Future<Output = Option<usize>> + Send>,
                    >
            });
            let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            nomifun_ai_agent::start_session_extraction_scanner(
                extractor,
                message_counts,
                shutdown_rx,
                None,
            );
        }
    }

    nomifun_cloud::start_cloud_telemetry(services.cloud_service.clone());
    crate::observation_telemetry::start_observation_telemetry(services.cloud_service.clone());

    // Wire the Desktop Gateway MCP deps now that the module services exist.
    // The gateway server itself started inside `AppServices::from_config`
    // (before the agent factory, which carries its connection config).
    //
    // requirement_service / auto_work_runner / idmm_service come from the
    // ROUTER STATES (not the bare singletons): those instances carry the
    // conversation-service / terminal-driver attachments the gateway's
    // autowork + idmm tools need, and share the live loop maps with the REST
    // routes so a gateway toggle and a UI toggle act on the same state.
    #[cfg(feature = "gateway")]
    let gateway_deps = Arc::new(nomifun_gateway::GatewayDeps {
        authoritative_user_id: services.authoritative_user_id.clone(),
        conversation_service: states.conversation.service.clone(),
        runtime_registry: services.agent_runtime_registry.clone(),
        cron_service: states.cron.cron_service.clone(),
        requirement_service: states.requirement.requirement_service.clone(),
        companion_service: services.companion_service.clone(),
        terminal_service: services.terminal_service.clone(),
        provider_repo: Arc::new(nomifun_db::SqliteProviderRepository::new(
            services.database.pool().clone(),
        )),
        provider_model_repo: Arc::new(nomifun_db::SqliteProviderModelRepository::new(
            services.database.pool().clone(),
        )),
        idmm_service: states.idmm.service.clone(),
        knowledge_service: services.knowledge_service.clone(),
        // 创意工坊 canvas index: a fresh repo over the same pool the workshop
        // routes/service use, backing the read-only nomi_workshop_list_canvases cap.
        workshop_repo: Arc::new(nomifun_db::SqliteWorkshopRepository::new(
            services.database.pool().clone(),
        )),
        // 创意工坊 canvas/asset + 生成引擎 services: the SAME singletons the
        // `/api/workshop/*` + `/api/creation/*` routes use, so the 画布助手 agent-op
        // queue is shared (gateway enqueues; an open frontend polls/acks the same
        // in-memory queue) and generation tasks land on the one live task queue.
        workshop_service: services.workshop_service.clone(),
        creation_service: services.creation_service.clone(),
        auto_work_runner: states.requirement.auto_work_runner.clone(),
        // System domain: reuse the SAME service instances the system routes use
        // (states.system is still owned here; it is moved into `system_routes`
        // later in `create_router_with_states`). A gateway theme/toggle/provider
        // change and a UI change then act on identical state.
        settings_service: states.system.settings_service.clone(),
        client_pref_service: states.system.client_pref_service.clone(),
        provider_service: states.system.provider_service.clone(),
        model_fetch_service: states.system.model_fetch_service.clone(),
        // Channel domain: same plugin manager / pairing / settings the
        // `/api/channels` routes use (states.channel is cloned, then moved
        // into `channel_routes` later).
        channel_state: states.channel.clone(),
        file_service: states.file.file_service.clone(),
        shell_service: states.shell.shell_service.clone(),
        mcp_config_service: states.mcp.config_service.clone(),
        mcp_activation_service: states.mcp.activation_service.clone(),
        extension_registry: states.extension.registry.clone(),
        hub_index_manager: states.hub.index_manager.clone(),
        hub_installer: states.hub.installer.clone(),
        skill_paths: states.skill.skill_paths.clone(),
        agent_service: states.agent.service.clone(),
        remote_agent_service: states.remote_agent.service.clone(),
        client_pref_repo: Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
            services.database.pool().clone(),
        )),
        // REST, model tools and boot recovery share the same public facade and
        // therefore one scheduler handle map and one durable state machine.
        agent_execution_engine: states.agent_execution.clone(),
        presentation_service: states.presentation.service.clone(),
        // Gateway is only an adapter to the one process-wide browser hub. An
        // unsupported/degraded host leaves this as `None`; it never creates a
        // fallback BrowserTool/Chromium owner inside the Gateway.
        #[cfg(feature = "browser-use")]
        browser_registry: services.browser_session_hub.as_ref().map(|hub| {
            nomifun_gateway::browser_registry::BrowserRegistry::from_hub(
                hub.as_ref().clone(),
            )
        }),
        // Computer-use: one shared desktop ComputerTool (no per-companion
        // isolation, no secret vault — the desktop is a single screen).
        #[cfg(feature = "computer-use")]
        computer_registry: Some(nomifun_gateway::computer_registry::ComputerRegistry::new()),
    });
    #[cfg(feature = "gateway")]
    services.inject_gateway_deps(gateway_deps.clone()).await;
    #[cfg(feature = "gateway")]
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: gateway MCP deps injected"
    );

    // Start the channel message loop.
    tokio::spawn(
        channel_components
            .message_loop
            .run(channel_components.message_rx),
    );
    // Start the busy-time queue drain (spec D1): it consumes `turn.completed`
    // envelopes from the same in-process bus the conversation service
    // publishes through, recovers persisted queued prompts on startup, and
    // expires stale ones.
    tokio::spawn(
        channel_components
            .queue_drain
            .run(services.event_bus.subscribe_user()),
    );

    // Spec D2: register the delivery-notify observer on the conversation
    // service instance that executes gateway `nomi_send_to_conversation`
    // turns (the same instance wired into GatewayDeps above). When a watched
    // turn completes, the observer injects a receipt message into the
    // requester session; a channel-bound requester relays the companion's
    // summary to its IM chat through the standard stream relay.
    let delivery_notify_observer = Arc::new(crate::delivery_notify::DeliveryNotifyObserver::new(
        states.conversation.service.clone(),
        services.agent_runtime_registry.clone(),
        services.authoritative_user_id.clone(),
        states.channel.repo.clone(),
        channel_components.manager.clone()
            as Arc<dyn nomifun_channel::stream_relay::ChannelSender>,
        channel_components.message_service.pending_decisions(),
        channel_components.message_service.asset_resolver(),
    ));
    states
        .conversation
        .service
        .with_turn_completion_observer(delivery_notify_observer);
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: channel message loop spawned"
    );

    // Restore enabled channel plugins (starts receiving IM messages)
    let chan_mgr = channel_components.manager;
    let chan_factory = channel_components.plugin_factory;
    {
        let mgr = chan_mgr.clone();
        let factory = chan_factory.clone();
        #[cfg(feature = "runtime")]
        let companion_service = services.companion_service.clone();
        tokio::spawn(async move {
            // Self-heal ghost owner bindings BEFORE restoring: a channel row
            // bound to a 伙伴 that was deleted before the delete-hook existed
            // (or missed by it) keeps reserving its bot identity
            // (UNIQUE(type,bot_key)), so re-enabling that bot under a live owner
            // fails with "already bound" forever. Unbind rows whose owner is no
            // longer in the roster so they become adoptable again. The roster is
            // scanned into memory at service construction, so an empty list
            // here means the owner really is gone.
            //
            // Owner binding is a companion concept, so the `store-core` profile
            // (no companion runtime) skips this reconciliation entirely.
            #[cfg(feature = "runtime")]
            {
                let live_companions: std::collections::HashSet<String> = companion_service
                    .list_companions()
                    .await
                    .into_iter()
                    .map(|c| c.companion_id)
                    .filter(|id| !id.is_empty())
                    .collect();
                // Safety valve: never mass-unbind on an ambiguous "no owners at all"
                // signal. If the user genuinely has zero companions, there is
                // nothing to reconcile against — skip rather than risk unbinding
                // every row.
                if live_companions.is_empty() {
                    tracing::info!("reconcile_orphaned_owners: empty roster, skipping to avoid mass-unbind");
                } else {
                    mgr.reconcile_orphaned_owners(&live_companions).await;
                }
            }

            if let Err(e) = mgr.restore_plugins(&factory).await {
                tracing::warn!(error = %e, "failed to restore channel plugins");
            }
        });
    }
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: channel plugin restore scheduled"
    );

    // Watchdog: plugin receive loops give up after exhausting their
    // reconnect budget, leaving DB + frontend claiming "running" for a dead
    // plugin. The watchdog persists the real status, broadcasts the change,
    // and attempts rate-limited automatic restarts.
    let _channel_watchdog = chan_mgr.spawn_watchdog(
        chan_factory,
        nomifun_channel::manager::WatchdogConfig::default(),
    );
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: channel plugin watchdog spawned"
    );

    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: route tree build started"
    );
    match nomifun_link::list_revoked_device_ids(services.database.pool()).await {
        Ok(ids) => {
            for id in &ids {
                services.jwt_service.revoke_link_device(id);
            }
        }
        Err(error) => {
            tracing::debug!(%error, "link revocation list unavailable at startup");
        }
    }
    let router = create_router_with_states(services, states);
    // Remote capability front door (/mcp): per-companion-token-authenticated MCP,
    // projecting the SAME Registry/GatewayDeps as the inward stdio bridge. The
    // presented bearer token resolves to a single companion_id (threaded into
    // CallerCtx), so every external connection acts as exactly one companion.
    // `nest` (NOT `merge`) scopes its token-auth layer + fallback to `/mcp` so
    // it can't hijack the app's global 404 fallback. Mounted only here (the full
    // app), not in `create_router_with_states`, so test harnesses that call that
    // directly are unaffected. The LAN listener's host_guard (DNS-rebind) still
    // wraps it at the listener level.
    //
    // `store-core` hosts mount none of these three: the remote front door is a
    // projection of the gateway registry, and that host runs no gateway (doc
    // `53` §3.6).
    #[cfg(feature = "gateway")]
    let router = router.nest(
        "/mcp",
        nomifun_public::public_mcp_router(
            gateway_deps.clone(),
            services.companion_token_validator.clone(),
            None,
        ),
    );
    // Curated "agent" profile endpoint — a tight do-work tool list for external
    // task-delegation agents (sibling of /mcp to avoid the catch-all conflict).
    #[cfg(feature = "gateway")]
    let router = router.nest(
        "/mcp-agent",
        nomifun_public::public_mcp_router(
            gateway_deps.clone(),
            services.companion_token_validator.clone(),
            Some(nomifun_public::AGENT_PROFILE_DOMAINS),
        ),
    );
    // REST /v1 adapter (human/script-facing), same registry + instance token,
    // also scoped via nest. Supports ?profile=agent.
    #[cfg(feature = "gateway")]
    let router = router.nest(
        "/v1",
        nomifun_public::public_rest_router(
            gateway_deps,
            services.companion_token_validator.clone(),
        ),
    );
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: router assembly completed"
    );
    router
}

#[cfg(test)]
mod realtime_bridge_tests {
    use super::{LagResyncCoalescer, forward_instance_events, forward_user_events};
    use nomifun_api_types::WebSocketMessage;
    use nomifun_realtime::{BroadcastEventBus, EventBroadcaster, UserEventSink, WebSocketManager, WsOutbound};
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    async fn receive_event(receiver: &mut mpsc::Receiver<WsOutbound>) -> WebSocketMessage<serde_json::Value> {
        let outbound = tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
            .await
            .expect("bridge must forward after lag")
            .expect("client channel must remain open");
        let WsOutbound::Text(text) = outbound else {
            panic!("expected a text event")
        };
        serde_json::from_str(&text).expect("forwarded websocket event must be valid JSON")
    }

    /// Each coalesced firing emits the backward-compatible inventory
    /// invalidation first, then the generic resync marker.
    async fn receive_resync_pair(
        receiver: &mut mpsc::Receiver<WsOutbound>,
        expected_skipped: u64,
    ) {
        let inventory = receive_event(receiver).await;
        assert_eq!(inventory.name, "browser.inventory.changed");
        assert_eq!(inventory.data["change_kind"], "resync_required");
        assert_eq!(inventory.data["skipped"], expected_skipped);

        let generic = receive_event(receiver).await;
        assert_eq!(generic.name, "sync.resync-required");
        assert_eq!(generic.data["scope"], "all");
        assert_eq!(generic.data["skipped"], expected_skipped);
    }

    #[tokio::test]
    async fn lag_resyncs_are_coalesced_with_a_guaranteed_trailing_broadcast() {
        let manager = Arc::new(WebSocketManager::new());
        let (client_tx, mut client_rx) = mpsc::channel(8);
        manager.add_client("owner-a".into(), "token".into(), client_tx);
        let coalescer = LagResyncCoalescer::new(
            Arc::clone(&manager),
            std::time::Duration::from_millis(200),
        );

        // A burst of lag errors: leading edge broadcasts immediately, the
        // rest coalesce into exactly one trailing broadcast at the interval.
        coalescer.on_lag(1);
        coalescer.on_lag(2);
        coalescer.on_lag(3);

        receive_resync_pair(&mut client_rx, 1).await;
        assert!(
            client_rx.try_recv().is_err(),
            "suppressed lags must not broadcast before the interval boundary"
        );

        // The scheduled trailing task fires at the interval boundary and no
        // invalidation is lost: the suppressed counts accumulate into it.
        receive_resync_pair(&mut client_rx, 5).await;
        assert!(
            client_rx.try_recv().is_err(),
            "three lag errors must produce exactly two coalesced firings"
        );

        // A later lag (outside the interval) broadcasts immediately again.
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        coalescer.on_lag(7);
        receive_resync_pair(&mut client_rx, 7).await;
    }

    #[tokio::test]
    async fn instance_bridge_emits_resync_to_all_clients_after_lag() {
        let bus = Arc::new(BroadcastEventBus::new(1));
        let receiver = bus.subscribe();
        bus.broadcast(WebSocketMessage::new("dropped", json!({})));
        bus.broadcast(WebSocketMessage::new("after-lag", json!({"seq": 2})));

        let manager = Arc::new(WebSocketManager::new());
        let (client_tx, mut client_rx) = mpsc::channel(4);
        let (other_tx, mut other_rx) = mpsc::channel(4);
        manager.add_client("owner-a".into(), "token".into(), client_tx);
        manager.add_client("owner-b".into(), "other-token".into(), other_tx);
        let task = tokio::spawn(forward_instance_events(
            receiver,
            manager,
            Arc::from("owner-a"),
        ));

        // Instance-bus lag drops instance-scoped events too, so every client
        // gets the same coalesced invalidation as on user-bus lag.
        receive_resync_pair(&mut client_rx, 1).await;
        receive_resync_pair(&mut other_rx, 1).await;

        // The bridge then continues from the newest event, still scoped to
        // the authoritative user.
        let event = receive_event(&mut client_rx).await;
        assert_eq!(event.name, "after-lag");
        assert_eq!(event.data["seq"], 2);
        assert!(other_rx.try_recv().is_err());
        task.abort();
    }

    #[tokio::test]
    async fn user_bridge_emits_resync_after_lag_and_keeps_normal_events_scoped() {
        // Keep only the newest envelope so every pre-existing event is
        // deterministically discarded before the bridge resumes.  With a
        // capacity of two, the middle event could survive the lag and be
        // legitimately delivered to the other owner, making this test assert
        // on scheduling rather than the resync contract.
        let bus = Arc::new(BroadcastEventBus::new(1));
        let receiver = bus.subscribe_user();
        // This first inventory event is observed before the later burst makes
        // the receiver lag. It models an already-open browser page.
        bus.send_to_user(
            "owner-a",
            WebSocketMessage::new("browser.inventory.changed", json!({"sequence": 1})),
        );

        let manager = Arc::new(WebSocketManager::new());
        let (owner_tx, mut owner_rx) = mpsc::channel(8);
        let (other_tx, mut other_rx) = mpsc::channel(8);
        manager.add_client("owner-a".into(), "token-a".into(), owner_tx);
        manager.add_client("owner-b".into(), "token-b".into(), other_tx);
        let task = tokio::spawn(forward_user_events(receiver, manager));

        let initial = receive_event(&mut owner_rx).await;
        assert_eq!(initial.name, "browser.inventory.changed");
        assert!(other_rx.try_recv().is_err());

        // Pause the task so a deterministic capacity overflow occurs after it
        // has already consumed the initial inventory event.
        task.abort();
        let receiver = bus.subscribe_user();
        bus.send_to_user("owner-a", WebSocketMessage::new("dropped-a", json!({})));
        bus.send_to_user("owner-b", WebSocketMessage::new("dropped-b", json!({})));
        bus.send_to_user(
            "owner-a",
            WebSocketMessage::new("after-lag", json!({"seq": 3})),
        );
        let manager = Arc::new(WebSocketManager::new());
        let (owner_tx, mut owner_rx) = mpsc::channel(8);
        let (other_tx, mut other_rx) = mpsc::channel(8);
        manager.add_client("owner-a".into(), "token-a".into(), owner_tx);
        manager.add_client("owner-b".into(), "token-b".into(), other_tx);
        let task = tokio::spawn(forward_user_events(receiver, manager));

        // Both clients receive the invalidation pair; neither frame carries
        // any inventory data from the dropped envelopes.
        for rx in [&mut owner_rx, &mut other_rx] {
            let inventory = receive_event(rx).await;
            assert_eq!(inventory.name, "browser.inventory.changed");
            assert_eq!(inventory.data["change_kind"], "resync_required");
            assert_eq!(inventory.data["resync_required"], true);
            assert!(inventory.data.get("sequence").is_none());

            let generic = receive_event(rx).await;
            assert_eq!(generic.name, "sync.resync-required");
            assert_eq!(generic.data["scope"], "all");
            assert!(generic.data.get("sequence").is_none());
        }

        let event = receive_event(&mut owner_rx).await;
        assert_eq!(event.name, "after-lag");
        assert_eq!(event.data["seq"], 3);
        assert!(other_rx.try_recv().is_err());
        task.abort();
    }
}

/// Create the application router with custom module states.
///
/// Used for testing when specific service overrides are needed
/// (e.g. injecting a mock HTTP server URL for version check).
pub fn create_router_with_states(services: &AppServices, states: ModuleStates) -> Router {
    let ws_state = build_ws_state(services);
    create_router_with_all_state(services, states, ws_state)
}

/// Create the application router with custom module states and WebSocket state.
///
/// Full-control variant used by tests that need to override
/// module services and WebSocket behaviour.
pub fn create_router_with_all_state(
    services: &AppServices,
    states: ModuleStates,
    ws_state: WsHandlerState,
) -> Router {
    let boot = Instant::now();
    tracing::info!("startup: route tree build with states started");
    services
        .ws_manager
        .ensure_heartbeat(ws_state.token_authenticator.clone());

    // One registry shared by the App Server router and the logout revocation
    // hook (`22` §7.1 A2): `POST /logout` drops that principal's App Server
    // connection tokens immediately, and the same registry serves their calls.
    let app_server_registry = nomifun_app_server::AppServerRegistry::default();
    let auth_state = AuthRouterState {
        jwt_service: services.jwt_service.clone(),
        user_repo: services.user_repo.clone(),
        cookie_config: services.cookie_config.clone(),
        qr_token_store: services.qr_token_store.clone(),
        session_revocation: Some(Arc::new(
            nomifun_app_server::AppServerSessionRevocation::new(app_server_registry.clone()),
        )),
    };

    let auth_mw_state = AuthState {
        jwt_service: services.jwt_service.clone(),
        user_repo: services.user_repo.clone(),
        cookie_config: services.cookie_config.clone(),
    };
    let instance_owner_state =
        InstanceOwnerState::new(services.authoritative_user_id.clone());

    // LAN robot gateway. Assembled here because this is where the
    // `ConversationService` the robot sessions dispatch through exists; the two
    // faces are mounted separately below because they belong in different
    // middleware groups. Robot sessions dispatch through the companion
    // runtime, so the `store-core` profile (no agent runtime) has no robot
    // gateway at all.
    #[cfg(feature = "runtime")]
    let robot_faces = services.robot.as_ref().map(|robot| {
        crate::robot_wiring::mount(
            robot,
            states.conversation.service.clone(),
            services.agent_runtime_registry.clone(),
            services.companion_service.clone(),
            services.authoritative_user_id.clone(),
            services.data_dir.clone(),
        )
    });

    // Per-companion Remote access-token mint/revoke/status endpoints. Local-trust
    // gated (the desktop webview's own per-boot secret) — merged into the pre-CSRF
    // section alongside the auth routes so it never falls under cookie-CSRF.
    #[cfg(feature = "runtime")]
    let companion_token_state = crate::router::companion_token_routes::CompanionTokenRouterState {
        companion_service: services.companion_service.clone(),
        provider_repo: services.provider_repo.clone(),
        token_repo: services.companion_token_repo.clone(),
        token_validator: services.companion_token_validator.clone(),
    };

    // The App Server owns no provider UI of its own: it reuses the system
    // provider service (encryption + model rows) when it registers providers
    // that came from the local agent-store config. The public model directory
    // (`models/list`) projects the same service.
    let app_server_provider_service = std::sync::Arc::new(states.system.provider_service.clone());
    // Same reason as the provider service above: the App Server writes the
    // per-model `output_limit`/`protocol` columns through the row-level face,
    // so it needs that service too. Cloned before `states.system` moves into
    // `system_routes` below.
    let app_server_provider_model_service =
        std::sync::Arc::new(states.system.provider_model_service.clone());

    // System routes protected by auth middleware
    let system_authenticated = protect_instance_owner(
        system_routes(states.system),
        &auth_mw_state,
        &instance_owner_state,
    );

    // App Server and first-party routes deliberately share this exact
    // Conversation module so one Nomi runtime/session can be resumed through
    // either transport without a parallel chat state machine.
    let app_server_conversation = states.conversation.clone();

    // Conversation routes protected by auth middleware
    let conversation_authenticated = conversation_routes(states.conversation.clone())
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    let conversation_ops_authenticated = conversation_ops_routes(states.conversation)
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    // Remote agent routes protected by auth middleware
    let remote_agent_authenticated = protect_instance_owner(
        remote_agent_routes(states.remote_agent),
        &auth_mw_state,
        &instance_owner_state,
    );

    // SSH host book (owner-only): saved connection profiles + test-connection.
    let ssh_host_authenticated = protect_instance_owner(
        nomifun_ssh::ssh_host_routes(states.ssh_host),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Meeting sessions (desktop-first, owner-scoped): capture control + voiceprints.
    let meeting_authenticated = protect_instance_owner(
        nomifun_audio::meeting_routes(states.meeting),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Voice models management (desktop settings & voice companion model
    // distribution) plus the voice-companion daemon bridge. Both are agent
    // runtime surfaces — the `store-core` profile runs no voice session and
    // distributes no models (doc `53` §3.6).
    #[cfg(feature = "runtime")]
    let voice_models_authenticated = {
    let voice_models_dir = std::env::var("VOICE_COMPANION_MODEL_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| services.data_dir.join("models"));
    nomifun_audio::register_active_model_dir(voice_models_dir.clone());
    let voice_models_manager = Arc::new(nomifun_voice_models::ModelManager::new(voice_models_dir.clone()));
    let voice_dialogue = Arc::new(crate::voice_dialogue::ProviderVoiceDialogue{
        provider_repo:services.provider_repo.clone(),provider_model_repo:services.provider_model_repo.clone(),encryption_key:services.encryption_key,workspace:services.work_dir.clone(),
    });
    let voice_companion_mgr_builder = crate::voice_companion_manager::VoiceCompanionProcessManager::new(
        voice_models_manager.clone(),
        &services.data_dir,
    )
    .with_companion_service(services.companion_service.clone())
    .with_dialogue(voice_dialogue.clone());

    let voice_runtime:Arc<dyn crate::voice_tasks::VoiceTaskRuntime>=Arc::new(crate::voice_task_runtime::ConversationVoiceRuntime {
        conversation:app_server_conversation.service.clone(),registry:services.agent_runtime_registry.clone(),models:voice_dialogue,
        presets:Some(states.preset.service.clone()),
    });
    let dialogue_recorder=Arc::new(crate::voice_companion_manager::ConversationVoiceDialogueRecorder::new(
        Arc::new(app_server_conversation.service.clone()),services.authoritative_user_id.to_string(),&services.data_dir,
    ).with_companion_service(services.companion_service.clone()).with_target_config(voice_companion_mgr_builder.target_selection())
        .with_active_window_candidate(voice_companion_mgr_builder.active_window_candidate()).with_execution_runtime(voice_runtime.clone()));
    let voice_companion_manager=Arc::new(voice_companion_mgr_builder.with_recorder(dialogue_recorder)
        .with_tasks(services.authoritative_user_id.to_string(),voice_runtime));
    crate::voice_companion_manager::VoiceCompanionProcessManager::register_global(
        voice_companion_manager.clone(),
    );
    {
        let weak_companion = Arc::downgrade(&voice_companion_manager);
        voice_models_manager.set_in_use_guard(Arc::new(move || {
            weak_companion
                .upgrade()
                .is_some_and(|manager| manager.voice_suite_in_use())
        }));
    }
    let companion_mgr_clone = voice_companion_manager.clone();
    tokio::spawn(async move {
        companion_mgr_clone.auto_start_if_enabled().await;
    });

    let voice_model_routes = nomifun_voice_models::voice_model_routes(voice_models_manager).layer(
        axum::middleware::from_fn_with_state(
            voice_companion_manager.clone(),
            crate::voice_companion_manager::model_write_guard_middleware,
        ),
    );
    let voice_all_routes = voice_model_routes
        .merge(nomifun_audio::voice_diagnostics_routes_with_dir(Some(voice_models_dir)))
        .merge(crate::voice_companion_manager::voice_companion_routes(voice_companion_manager));

    let voice_models_authenticated = protect_instance_owner(
        voice_all_routes,
        &auth_mw_state,
        &instance_owner_state,
    );
    voice_models_authenticated
    };

    // Unified agent listing/refresh/test routes + developer-mode eval lab.
    let agent_authenticated = protect_instance_owner(
        agent_routes(states.agent.clone()).merge(eval_routes(states.agent)),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Phase 3 (review #6/#12): global model-failover config GET/PUT, auth-gated.
    // Path string must match the frontend `agentModelFailover` exactly.
    let model_failover_authenticated = protect_instance_owner(
        model_failover_routes(ModelFailoverRouterState {
            client_prefs: Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
                services.database.pool().clone(),
            )),
        }),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Connection test routes (Bedrock, Gemini) protected by auth middleware
    let connection_test_authenticated = protect_instance_owner(
        connection_test_routes(states.connection_test),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Filesystem access executes as the backend OS user and includes the app
    // data directory. It is therefore installation-owner control, not a
    // row-scoped multi-user resource.
    let file_authenticated = protect_instance_owner(
        file_routes(states.file),
        &auth_mw_state,
        &instance_owner_state,
    );

    // MCP routes protected by auth middleware
    let mcp_authenticated = protect_instance_owner(
        mcp_routes(states.mcp.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Extension routes protected by auth middleware
    let extension_authenticated = protect_instance_owner(
        extension_routes(states.extension),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Hub routes protected by auth middleware
    let hub_authenticated = protect_instance_owner(
        hub_routes(states.hub),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Skill routes protected by auth middleware
    let skill_authenticated = protect_instance_owner(
        skill_routes(states.skill.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );
    // Skill avatars are referenced by plain `<img>` tags and must not sit
    // behind the owner auth middleware.
    let skill_icon_public = skill_icon_routes(states.skill.clone());

    // Presentation capability: host-managed ppt-master install + readiness
    // (same service instance the gateway presentation tools use).
    let presentation_authenticated = protect_instance_owner(
        presentation_routes(states.presentation.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Channel routes protected by auth middleware
    let channel_authenticated = protect_instance_owner(
        channel_routes(states.channel),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Cron routes protected by auth middleware
    #[cfg(feature = "cron")]
    let cron_authenticated = cron_routes(states.cron)
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    // Requirements Platform routes protected by auth middleware
    #[cfg(feature = "runtime")]
    let requirement_authenticated = protect_instance_owner(
        requirement_routes(states.requirement),
        &auth_mw_state,
        &instance_owner_state,
    );

    // IDMM (Intelligent Decision-Making Mode) routes protected by auth middleware
    #[cfg(feature = "runtime")]
    let idmm_authenticated = protect_instance_owner(
        idmm_routes(states.idmm),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Companion (nomi) routes protected by auth middleware
    #[cfg(feature = "runtime")]
    let companion_authenticated = protect_instance_owner(
        companion_routes(states.companion.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    let appearance_authenticated = protect_instance_owner(
        appearance_routes(states.appearance.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // 客服独立域 (customer-service domain) — roster/bindings/notes/dialogues
    // REST surface. Protected by auth middleware.
    #[cfg(feature = "runtime")]
    let customer_service_authenticated = protect_instance_owner(
        customer_service_routes(states.customer_service.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // 创意工坊 (Creative Workshop) canvas/asset routes + 生成引擎 (creation) task
    // routes — owner-only management surface, behind auth middleware (same as
    // knowledge). The read-only binary serve routes (`/files/{id}`,
    // `/canvas-thumbs/{id}`) are split off into `workshop_public_routes` below,
    // mounted auth-exempt like the companion figure images. `states.workshop`
    // is cloned so both routers share the one live service (agent-op queue etc).
    let workshop_authenticated = protect_instance_owner(
        workshop_routes(states.workshop.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );
    let creation_authenticated = protect_instance_owner(
        creation_routes(states.creation),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Knowledge Base platform routes protected by auth middleware
    let knowledge_authenticated = protect_instance_owner(
        knowledge_routes(states.knowledge),
        &auth_mw_state,
        &instance_owner_state,
    );
    let learning_authenticated = protect_instance_owner(
        learning_routes(states.learning),
        &auth_mw_state,
        &instance_owner_state,
    );

    let poi_authenticated = poi_routes(states.poi)
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    let insights_authenticated = insights_routes(states.insights)
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    #[cfg(feature = "runtime")]
    let media_authenticated = media_routes(states.media)
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    #[cfg(feature = "runtime")]
    let vimax_authenticated = protect_instance_owner(
        vimax_routes(states.vimax),
        &auth_mw_state,
        &instance_owner_state,
    );

    #[cfg(feature = "runtime")]
    let briefing_authenticated = protect_instance_owner(
        briefing_routes(states.briefing),
        &auth_mw_state,
        &instance_owner_state,
    );

    #[cfg(feature = "runtime")]
    let video_canvas_authenticated = protect_instance_owner(
        video_canvas_routes(states.video_canvas.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    let expert_install_authenticated = crate::expert_package_install::expert_install_routes(
        crate::expert_package_install::ExpertInstallState::new(
            states.cloud.service.clone(),
            states.preset.service.clone(),
            states.skill.skill_paths.clone(),
            services.data_dir.clone(),
        ),
    )
    .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    let cloud_authenticated = cloud_routes(states.cloud)
        .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));

    // Webhook + tag-settings routes protected by auth middleware
    let webhook_authenticated = protect_instance_owner(
        webhook_routes(states.webhook),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Persistent Agent collaboration routes protected by auth middleware.
    let agent_execution_authenticated = protect_instance_owner(
        agent_execution_routes(states.agent_execution.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Reusable collaboration inputs are configuration, not a second runtime
    // state machine. They share the same Engine facade and auth boundary.
    let agent_execution_template_authenticated = protect_instance_owner(
        agent_execution_template_routes(states.agent_execution.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Versioned App Server protocol boundary. Agent Store consumers use this
    // connection lifecycle instead of calling allo UI routes directly.
    let plugin_snapshot_repository: Arc<dyn IPluginSnapshotRepository> = Arc::new(
        nomifun_db::SqlitePluginSnapshotRepository::new(services.database.pool().clone()),
    );
    let import_root = services.work_dir.join("agent-store-imports");
    // Plugin-level snapshot assets (`import/assets` · `import/asset`, doc `38`):
    // one provider over the immutable import snapshot cache, shared by the wire
    // face and the export adapter (`with_assets` below), so the pack's `assets`
    // address space and the byte face are the same thing by construction (I1).
    let snapshot_assets: std::sync::Arc<dyn nomifun_app_server::SnapshotAssetProvider> =
        std::sync::Arc::new(crate::app_server_snapshot_assets::AppServerSnapshotAssets::new(
            import_root.clone(),
        ));
    // Shared Agent Store Installer: used by the `installs` capability and by
    // marketplace remove-cascade (uninstalls snapshots imported from a market).
    //
    // The profile is a compile-time decision (doc `53` §3.6): the `store-core`
    // host registers resources for a caller-owned agent, every other host keeps
    // the Preset + copied-skill behaviour.
    let install_profile = if cfg!(feature = "store-core") {
        crate::app_server_installer::InstallProfile::StoreCore
    } else {
        crate::app_server_installer::InstallProfile::Full
    };
    let installer: std::sync::Arc<dyn nomifun_app_server::InstallProvider> = std::sync::Arc::new(
        crate::app_server_installer::AppServerInstallProvider::new_with_profile(
            import_root.clone(),
            states.skill.skill_paths.user_skills_dir.clone(),
            plugin_snapshot_repository.clone(),
            std::sync::Arc::new(crate::app_server_installer::AppServerPresetRegistrar::new(
                states.preset.service.clone(),
            )),
            std::sync::Arc::new(crate::app_server_installer::AppServerMcpRegistrar::new(
                states.mcp.config_service.clone(),
            )),
            install_profile,
        ),
    );
    // `[import].strict_dependencies` (`16` R23 / `17` §7): one policy for every
    // import path — the imports catalog, marketplace entries, and the store's
    // one-click install. Built once here so the consumers cannot drift apart
    // (and so the config file is read once, not per provider).
    let importer = nomifun_importer::ImporterService::new(
        import_root.clone(),
        plugin_snapshot_repository.clone(),
    )
    .with_strict_dependencies(super::state::strict_dependencies_enabled(services));
    // One marketplace-asset resolver shared by the store and the read-side
    // catalogs: an installed product (skill on disk / connector in mcp_servers)
    // borrows the icon of the market entry it came from, so the installed
    // panel renders real icons instead of initial badges.
    let app_server_entry_assets =
        crate::app_server_entry_assets::AppServerEntryAssets::new(
            plugin_snapshot_repository.clone(),
            services.work_dir.join("agent-store-markets"),
        );
    let app_server_state = AppServerRouterState {
        registry: app_server_registry,
            // The agent/team execution surface is a `store-core` exclusion: the
            // host runs no agent, and each field is absent from the narrowed
            // App Server (doc `53` §3.6).
            #[cfg(feature = "runtime")]
            runtime: Some(AgentRuntimeAdapter::new(states.agent_execution.clone())),
            #[cfg(feature = "runtime")]
            conversation_service: Some(app_server_conversation.service.clone()),
            #[cfg(feature = "runtime")]
            conversation_runtime_registry: Some(app_server_conversation.runtime_registry.clone()),
            #[cfg(feature = "runtime")]
            preset_service: Some(states.preset.service.clone()),
            idempotency: Some(Arc::new(nomifun_db::SqliteAppServerIdempotencyRepository::new(
                services.database.pool().clone(),
            ))),
            run_mappings: Some(Arc::new(nomifun_db::SqliteAppServerRunMappingRepository::new(
                services.database.pool().clone(),
            ))),
            workspaces: Some(Arc::new(nomifun_db::SqliteAppServerWorkspaceRepository::new(
                services.database.pool().clone(),
            ))),
            workspace_resolver: Some(Arc::new(
                nomifun_app_server::FilesystemWorkspaceResolver::new(&services.work_dir)
                    .expect("App Server workspace registry must be available at router startup"),
            )),
            event_bus: Some(services.event_bus.clone()),
            provider_service: Some(app_server_provider_service.clone()),
            provider_model_service: Some(app_server_provider_model_service.clone()),
            models: Some(std::sync::Arc::new(
                crate::app_server_catalog::AppServerModelCatalog::new(
                    app_server_provider_service.clone(),
                    services.agent_store_config_path.clone(),
                ),
            )),
            agent_store_config_path: services.agent_store_config_path.clone(),
            // The host's own answer to "do you use `mcp.json`?" — the settings
            // screen has to be able to say "declared here, inert here".
            adopt_store_mcp_declarations: Some(services.adopt_store_mcp_declarations),
            // Agent Store Skill/Connector catalog over the system services.
            // `None` keeps the capabilities off and yields
            // `unsupported_operation` on the protocol surface; production
            // always wires them. Both catalogs share one marketplace-asset
            // resolver so an installed product shows its market icon.
            skills: Some(Arc::new(
                crate::app_server_catalog::AppServerSkillCatalog::new(
                    states.skill.skill_paths.clone(),
                )
                .with_assets(app_server_entry_assets.clone()),
            )),
            // Skill file tree read face (`skill/files` / `skill/file`, doc 24 §4).
            // Same `SkillPaths` as the catalog so an id the catalog publishes
            // always resolves here; the id space intentionally cannot drift.
            skill_files: Some(Arc::new(
                crate::app_server_skill_files::AppServerSkillFiles::new(
                    states.skill.skill_paths.clone(),
                ),
            )),
            // Skill write face (`skill/create|update|delete`, `16` R17 / W12).
            // Same `SkillPaths` as the read catalog, so the id the write face
            // resolves and the id `skill/get` serves can never disagree.
            skill_writes: Some(Arc::new(nomifun_app_server::SkillAdmin::new(
                states.skill.skill_paths.clone(),
            ))),
            connectors: Some(Arc::new(
                crate::app_server_catalog::AppServerConnectorCatalog::new(
                    states.mcp.config_service.clone(),
                    states.mcp.connection_test_service.clone(),
                    states.mcp.oauth_service.clone(),
                )
                .with_assets(app_server_entry_assets.clone())
                // The declaration an imported connector shipped lives in its
                // snapshot (`34` §5.2); this is what lets `connector/get` describe
                // the form and the mode instead of guessing `oauth` from the
                // transport.
                .with_credentials(
                    crate::app_server_credentials::AppServerConnectorCredentials::new(Arc::new(
                        nomifun_db::SqlitePluginSnapshotRepository::new(
                            services.database.pool().clone(),
                        ),
                    )),
                ),
            )),
            connector_auth: Some(Arc::new(
                crate::app_server_catalog::AppServerConnectorAuth::new(
                    states.mcp.config_service.clone(),
                    states.mcp.oauth_service.clone(),
                ),
            )),
            // The credential **write** face (`34` §6.1). Same declaration reader
            // as the catalog, plus the two things a write needs: the MCP config
            // service (plain values) and the host config path (credentials).
            // Absent on a host that declares no config file: the catalog still
            // describes the form, and `connector/credential/*` answers
            // `unsupported_operation` rather than inventing a place to write.
            connector_credentials: services.agent_store_config_path.clone().map(|path| {
                Arc::new(
                    crate::app_server_credentials::AppServerConnectorCredentials::new(Arc::new(
                        nomifun_db::SqlitePluginSnapshotRepository::new(
                            services.database.pool().clone(),
                        ),
                    ))
                    .with_writer(states.mcp.config_service.clone(), path),
                ) as Arc<dyn nomifun_app_server::ConnectorCredentialProvider>
            }),
            // Connector call proxy (`connector/call`, doc 24 §5). Wired
            // unconditionally, but the provider's first gate is the host's
            // `[connector_proxy]` policy — an opted-out host refuses every call
            // without touching the database, so "wired" never means "callable".
            connector_calls: Some(Arc::new(
                crate::app_server_connector_call::AppServerConnectorCall::new(
                    states.mcp.config_service.clone(),
                    states.mcp.connection_test_service.clone(),
                    services.connector_proxy_policy.clone(),
                ),
            )),
            // Agent Store Importer / PluginSnapshot catalog (roadmap Phase 1).
            // The importer writes only into the work-dir-owned immutable
            // cache; source paths stay internal.
            imports: Some(Arc::new(
                crate::app_server_importer::AppServerImportProvider::new(
                    importer.clone(),
                    plugin_snapshot_repository.clone(),
                ),
            )),
            // Agent Store Installer (roadmap Phase 2): materializes snapshot
            // components into the runtime (skills root / Presets / MCP config).
            installs: Some(installer.clone()),
            // Resolved local view of an installed snapshot (doc `53` §3.3):
            // publishes where the installed bytes already are instead of
            // copying them for a caller that runs its own agent.
            resources: Some(Arc::new(
                crate::app_server_resource_manifest::AppServerResourceManifests::new(
                    import_root.clone(),
                    plugin_snapshot_repository.clone(),
                    Some(snapshot_assets.clone()),
                ),
            )),
            // Agent Store Marketplaces (roadmap Phase 2): directory catalogs
            // discovered on the trusted host; entries import through the same
            // snapshot pipeline with provenance linkage.
            markets: Some(Arc::new(
                crate::app_server_marketplace::AppServerMarketplaceProvider::new(
                    importer.clone(),
                    Arc::new(nomifun_db::SqliteMarketplaceRepository::new(
                        services.database.pool().clone(),
                    )),
                    installer.clone(),
                    services.work_dir.join("agent-store-markets"),
                ),
            )),
            agent_catalog: Some(Arc::new(
                crate::app_server_importer::AppServerAgentCatalog::new(
                    plugin_snapshot_repository.clone(),
                ),
            )),
            team_catalog: Some(Arc::new(
                crate::app_server_importer::AppServerTeamCatalog::new(
                    plugin_snapshot_repository.clone(),
                ),
            )),
            // Expert **definition export** (`agent/export`, `team/export`, doc
            // `32`). Wired unconditionally, like `connector_calls`: the provider's
            // first gate is the host's `[expert_export]` policy, so "wired" never
            // means "exportable". What it hands out is a *definition* — the
            // persona, the model hints, skill references and the team roster —
            // never execution semantics, credentials or skill bytes. The asset
            // provider above fills the pack's `assets` list (doc `38` I1).
            expert_packs: Some(Arc::new(
                crate::app_server_expert_export::AppServerExpertExport::new(
                    plugin_snapshot_repository.clone(),
                    Arc::new(
                        crate::app_server_expert_export::AppServerExpertPresetReader::new(
                            states.preset.service.clone(),
                        ),
                    ),
                    services.expert_export_policy.clone(),
                )
                .with_assets(snapshot_assets.clone()),
            )),
            // The same facade every other host surface uses: `team/run` materializes
            // the Team template and reverse-maps the Leader's execution here.
            #[cfg(feature = "runtime")]
            engine: Some(states.agent_execution.clone()),
            // Winget-style unified store: aggregated items over all enabled
            // marketplaces with install state + one-click install.
            store: Some(Arc::new(
                crate::app_server_store::AppServerStoreProvider::new(
                    Arc::new(crate::app_server_marketplace::AppServerMarketplaceProvider::new(
                        importer.clone(),
                        Arc::new(nomifun_db::SqliteMarketplaceRepository::new(
                            services.database.pool().clone(),
                        )),
                        installer.clone(),
                        services.work_dir.join("agent-store-markets"),
                    )),
                    Arc::new(nomifun_db::SqliteMarketplaceRepository::new(
                        services.database.pool().clone(),
                    )),
                    plugin_snapshot_repository.clone(),
                    importer.clone(),
                    installer,
                    services.work_dir.join("agent-store-markets"),
                ),
            )),
            // Plugin-level snapshot asset read face (`import/assets` ·
            // `import/asset`, doc `38`). Same `import_root` the public display
            // asset route reads, so a snapshot id admits the same directories on
            // both faces.
            snapshot_assets: Some(snapshot_assets.clone()),
            snapshot_assets_root: Some(import_root.clone()),
    };
    // D-SDK-1 ①: warm the default marketplaces at startup instead of waiting for
    // the first store/market request, so a cold install's mirroring overlaps with
    // app boot rather than with the user's first click. Guarded: a caller that
    // builds this state outside a Tokio runtime keeps the lazy path in the
    // request handlers.
    if tokio::runtime::Handle::try_current().is_ok() {
        nomifun_app_server::warm_default_marketplaces(&app_server_state);
        // D7 ①: the auto-update sweep is off unless `[marketplace]
        // auto_update_interval_hours` is declared, and even then only official
        // sources are polled. Same runtime guard as the warm-up above.
        nomifun_app_server::start_marketplace_auto_update(&app_server_state);
        // k02: 学习域自动维护回合（findings 水位消费 + 先修补后挂载）。默认
        // 开、间隔 360 分钟；`NOMI_LEARNING_AUTO_MAINTENANCE=off` 不注册。
        //
        // Maintenance drives agent turns, which the `store-core` profile has no
        // runtime for (doc `53` §3.6), so it is compiled out with that surface.
        #[cfg(feature = "runtime")]
        nomifun_app_server::start_learning_auto_maintenance(
            services.learning_service.clone(),
            services.database.pool().clone(),
        );
    }
    // Display assets (avatars / market icons) are referenced by plain
    // `<img>` tags and must not sit behind the owner auth middleware.
    let app_server_public =
        nomifun_app_server::app_server_public_routes(app_server_state.clone());
    let app_server_authenticated = protect_instance_owner(
        app_server_routes(app_server_state),
        &auth_mw_state,
        &instance_owner_state,
    );

    // P3-X2: per-pet browser-use credential secret routes protected by auth middleware
    let secret_authenticated = protect_instance_owner(
        secret_routes(states.secret),
        &auth_mw_state,
        &instance_owner_state,
    );

    // PTY, Office and shell operations all execute in the backend OS account.
    // SQL owner columns cannot sandbox processes sharing that uid.
    let terminal_authenticated = protect_instance_owner(
        terminal_routes(states.terminal),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Office routes protected by auth middleware
    #[cfg(feature = "runtime")]
    let office_authenticated = protect_instance_owner(
        office_routes(states.office.clone()),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Shell + STT routes protected by auth middleware
    let shell_authenticated = protect_instance_owner(
        shell_routes(states.shell),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Preset catalog and resolver routes protected by auth middleware.
    let preset_authenticated = protect_instance_owner(
        preset_routes(states.preset),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Computer-use OS permission status + prompt (macOS TCC). Stateless: the
    // handlers probe/trigger the host process's own grants. Auth-gated like the
    // other diagnostic endpoints. Registered on every build (handlers degrade to
    // null/no-op off macOS / non-computer-use), so the shared settings UI can
    // always query without a 404.
    let computer_permissions_authenticated = protect_instance_owner(
        Router::new()
            .route("/api/computer/permissions", get(computer_permission_status))
            .route(
                "/api/computer/permissions/request",
                post(request_computer_permission),
            )
            .route(
                "/api/computer/permissions/open-settings",
                post(open_permission_settings),
            ),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Registration templates and status are read-only owner diagnostics.
    let knowledge_registration_read_authenticated = protect_instance_owner(
        Router::new()
            .route(
                "/api/terminals/mcp-register-template",
                get(mcp_register_template_handler),
            )
            .route(
                "/api/terminals/knowledge-global-status",
                get(knowledge_global_status_handler),
            ),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Config and CLI mutations require BOTH the installation owner identity
    // and the per-boot local-desktop trust proof. A remote login, even for the
    // owner account, cannot write files or execute `codex mcp` on the host.
    let knowledge_registration_write_local = protect_instance_owner(
        Router::new()
            .route(
                "/api/terminals/register-knowledge",
                post(register_knowledge_handler),
            )
            .route(
                "/api/terminals/register-knowledge-global",
                post(register_knowledge_global_handler),
            )
            .route(
                "/api/terminals/unregister-knowledge-global",
                post(unregister_knowledge_global_handler),
            )
            .route_layer(middleware::from_fn(require_local_trust_middleware)),
        &auth_mw_state,
        &instance_owner_state,
    );

    // Office iframe GETs cannot carry the app auth header. Authenticated start
    // mints a high-entropy, in-memory session capability in the URL path; these
    // routes accept only that revocable capability and never a caller-owned port.
    #[cfg(feature = "runtime")]
    let office_proxy = office_proxy_routes(states.office);
    let public_assets = asset_routes(AssetRouterState::default());
    // Figure-image serving — exempt from auth: `<img>`/`new Image()` can't carry
    // the local-trust header, so the desktop webview would 403 every figure
    // thumbnail and the desktop companion would render blank. GET-only, opaque
    // unguessable ids; listing/creation stay authenticated. See `companion_public_routes`.
    #[cfg(feature = "runtime")]
    let companion_public = companion_public_routes(states.companion);
    let appearance_public = appearance_public_routes(states.appearance);

    // 创意工坊 asset/thumbnail serving — exempt from auth for the same reason as
    // companion figure images: `<img>`/`<video>` subresource loads can't carry
    // the local-trust header, so an authenticated route would 403 every asset
    // preview and canvas gallery thumbnail. GET-only, opaque bare UUIDv7 asset
    // and canvas ids; listing/upload/mutation stay authenticated.
    let workshop_public = workshop_public_routes(states.workshop);
    #[cfg(feature = "runtime")]
    let video_canvas_public = video_canvas_public_routes(states.video_canvas);

    // WebSocket upgrade route — exempt from CSRF (no cookie-based
    // double-submit) but still gets security response headers.
    let ws_routes = Router::new()
        .route("/ws", get(ws_upgrade_handler))
        .with_state(ws_state.clone());
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: route groups built"
    );

    // Phase 2b: 「登录我的浏览器」——用户一键拉起可见登录浏览器(共享 profile),登录一次后静默会话复用。
    // 仅 browser-use 构建(需 CDP 引擎);面向桌面(headful 需显示器)。auth 中间件保护(与其它诊断端点同)。
    #[cfg(feature = "browser-use")]
    let browser_login_authenticated = {
        let login_state = crate::router::browser_login::BrowserLoginState::new(
            services.browser_session_hub.clone(),
            services.authoritative_user_id.clone(),
            // Boot-time snapshot source for the effective-source echo (F67);
            // the same store the composition root froze into the Hub's engine
            // template at startup.
            Some(Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
                services.database.pool().clone(),
            ))),
        );
        protect_instance_owner(
            Router::new()
                .route(
                    "/api/browser/login/open",
                    post(crate::router::browser_login::open_browser_login),
                )
                .route(
                    "/api/browser/login/close",
                    post(crate::router::browser_login::close_browser_login),
                )
                .route(
                    "/api/browser/login/status",
                    get(crate::router::browser_login::browser_login_status),
                )
                .with_state(login_state),
            &auth_mw_state,
            &instance_owner_state,
        )
    };

    // Browser inventory and lifecycle management are projections over the
    // process-wide Hub. Page execution remains Agent-only.
    // The state may deliberately carry `None` while a browser-enabled host is
    // degraded; handlers then return a stable 501 and never launch a private
    // fallback engine.
    #[cfg(feature = "browser-use")]
    let (browser_management_user_authenticated, browser_management_owner_authenticated) = {
        let state = crate::router::browser_management::BrowserManagementState::new(
            services.browser_session_hub.clone(),
            Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
                services.database.pool().clone(),
            )),
            services.authoritative_user_id.clone(),
        );
        let user_routes =
            crate::router::browser_management::browser_management_user_routes(state.clone())
                .route_layer(from_fn_with_state(auth_mw_state.clone(), auth_middleware));
        let owner_routes = protect_instance_owner(
            crate::router::browser_management::browser_management_owner_routes(state),
            &auth_mw_state,
            &instance_owner_state,
        );
        (user_routes, owner_routes)
    };

    let link = nomifun_link::LinkHub::new(
        services.database.pool().clone(),
        services.authoritative_user_id.clone(),
        services.jwt_service.clone(),
    );
    let cloud = services.cloud_service.clone();
    link.set_paired_hook(Arc::new(move |notice| {
        let Some(host) = nomifun_link::current_host() else {
            return;
        };
        let cloud = cloud.clone();
        let body = nomifun_cloud::flowy::LinkDeviceUpsert {
            device_id: notice.device_id,
            host_fingerprint: host.fingerprint,
            display_name: notice.display_name,
            platform: notice.platform,
            wake_enabled: Some(notice.wake_enabled),
            app_version: notice.app_version,
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                cloud.try_register_link_device(body).await;
            });
        }
    }));
    let revoker = link.clone();
    let link_gate = link.clone();
    nomifun_cloud::set_link_revocation_hook(Arc::new(move |device_ids| {
        let revoker = revoker.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                revoker.apply_revocations(&device_ids).await;
            });
        }
    }));

    let router = Router::new()
        .route("/health", get(health_check))
        .merge(auth_routes(auth_state))
        .merge(nomifun_link::routes(link))
        .merge(system_authenticated)
        .merge(computer_permissions_authenticated)
        .merge(knowledge_registration_read_authenticated)
        .merge(knowledge_registration_write_local)
        .merge(conversation_authenticated)
        .merge(conversation_ops_authenticated)
        .merge(remote_agent_authenticated)
        .merge(ssh_host_authenticated)
        .merge(meeting_authenticated)
        .merge(agent_authenticated)
        .merge(model_failover_authenticated)
        .merge(connection_test_authenticated)
        .merge(file_authenticated)
        .merge(mcp_authenticated)
        .merge(extension_authenticated)
        .merge(hub_authenticated)
        .merge(skill_authenticated)
        .merge(presentation_authenticated)
        .merge(channel_authenticated)
        .merge(appearance_authenticated)
        .merge(workshop_authenticated)
        .merge(creation_authenticated)
        .merge(knowledge_authenticated)
        .merge(learning_authenticated)
        .merge(poi_authenticated)
        .merge(insights_authenticated)
        .merge(cloud_authenticated)
        .merge(expert_install_authenticated)
        .merge(webhook_authenticated)
        .merge(agent_execution_authenticated)
        .merge(agent_execution_template_authenticated)
        .merge(app_server_authenticated)
        .merge(secret_authenticated)
        .merge(terminal_authenticated)
        .merge(shell_authenticated)
        .merge(preset_authenticated);

    #[cfg(feature = "cron")]
    let router = router.merge(cron_authenticated);

    // Media family (media generation / ViMax / video canvas / news briefing /
    // office document proxy): agent-runtime surfaces, so the `store-core`
    // profile serves none of these route groups (doc `53` §3.6).
    #[cfg(feature = "runtime")]
    let router = router
        .merge(media_authenticated)
        .merge(vimax_authenticated)
        .merge(briefing_authenticated)
        .merge(video_canvas_authenticated)
        .merge(office_authenticated);

    // Agent-runtime domains (requirements / smart decision / companion /
    // customer service). The `store-core` profile hosts resources only, so none
    // of these route groups exist there (doc `53` §3.6).
    #[cfg(feature = "runtime")]
    let router = router
        .merge(crate::router::companion_token_routes::companion_token_routes(companion_token_state))
        .merge(requirement_authenticated)
        .merge(idmm_authenticated)
        .merge(companion_authenticated)
        .merge(customer_service_authenticated)
        .merge(voice_models_authenticated);

    // Robot management face (owner-only), same group and same gates as the SSH
    // host book: the desktop UI is talking, not a device.
    #[cfg(feature = "runtime")]
    let router = match robot_faces.as_ref() {
        Some(faces) => router.merge(protect_instance_owner(
            faces.admin.clone(),
            &auth_mw_state,
            &instance_owner_state,
        )),
        None => router,
    };

    // Phase 2b: mount the login-browser routes (browser-use builds only).
    #[cfg(feature = "browser-use")]
    let router = router
        .merge(browser_management_user_authenticated)
        .merge(browser_management_owner_authenticated)
        .merge(browser_login_authenticated);

    // CSRF (Double Submit Cookie) protects cookie-authenticated (remote
    // browser) requests. It is skipped entirely under NoAuth, and skips
    // per-request for locally-trusted (header-trusted) requests inside the
    // middleware itself.
    let router = if services.auth_policy.is_no_auth() {
        router
    } else {
        router.layer(middleware::from_fn_with_state(
            services.cookie_config.clone(),
            csrf_middleware,
        ))
    };
    // Companion figure-image serving is part of the companion runtime domain;
    // the `store-core` profile has no companion drawings to serve.
    #[cfg(feature = "runtime")]
    let router = router.merge(companion_public);

    // Office iframe proxy and video-canvas asset serving are part of the media
    // family; the `store-core` profile serves neither (doc `53` §3.6).
    #[cfg(feature = "runtime")]
    let router = router.merge(office_proxy).merge(video_canvas_public);

    let router = router
    .merge(ws_routes)
    .merge(public_assets)
    .merge(appearance_public)
    .merge(workshop_public)
    .merge(app_server_public)
    .merge(skill_icon_public);

    // Robot device face. `nest` (not `merge`) scopes it to `/robot`, and it sits
    // in this post-CSRF group on purpose: a robot presents a bearer token minted
    // by its own OTA response and has neither a cookie nor a session, so
    // cookie-CSRF has nothing to protect and would only reject it. It still
    // inherits the security headers, the body limit and the access log below.
    #[cfg(feature = "runtime")]
    let router = match robot_faces {
        Some(faces) => router.nest("/robot", faces.device),
        None => router,
    };

    let router = router.layer(middleware::from_fn(security_headers_middleware));

    // Raise the default request body limit from axum's 2MB default to
    // `BODY_LIMIT` (10MB). Routes that need a larger cap (e.g. `/api/fs/upload`)
    // disable this default and install their own `RequestBodyLimitLayer`.
    let router = router.layer(DefaultBodyLimit::max(nomifun_common::constants::BODY_LIMIT));

    let router = with_access_log(router);
    let router = router.layer(middleware::from_fn_with_state(
        link_gate,
        nomifun_link::link_step_up_middleware,
    ));

    // Global, OUTERMOST trust resolution: runs before CSRF and per-route auth so
    // both can read the `LocalTrusted` marker / injected system `CurrentUser`.
    // Under TrustLocalToken the desktop webview's per-boot secret header grants
    // trust; under NoAuth every request is trusted; under Required none is.
    let trust_state = TrustState {
        policy: services.auth_policy,
        local_trust_secret: services.local_trust_secret.clone(),
        authoritative_user_id: services.authoritative_user_id.clone(),
    };
    let router = router.layer(middleware::from_fn_with_state(
        trust_state,
        trust_resolve_middleware,
    ));

    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis(),
        "startup: route tree build with states completed"
    );

    // Permissive CORS for the desktop's own cross-origin webview (its document
    // origin is `tauri://` / `http://tauri.localhost`, not the loopback port).
    // Safe even on the LAN-bound listener: the trust secret rides a header (not
    // a cookie), so an `Any`-origin attacker page can neither read it nor read
    // cross-origin responses. Remote browsers are served same-origin and do not
    // rely on CORS.
    //
    // `allow_private_network(true)` is required for Chromium/WebView2 Private
    // Network Access: the desktop page origin (`http://tauri.localhost`) treating
    // a fetch to `http://127.0.0.1:<port>` as a public→private hop will preflight
    // with `Access-Control-Request-Private-Network: true`. Without the matching
    // allow header the preflight fails as TypeError "Failed to fetch", which the
    // renderer surfaces as "backend unreachable" on first `/api/system/info`.
    if services.auth_policy.allows_local_webview() {
        let cors = CorsLayer::new()
            .allow_origin(Any)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers(Any)
            // The App Server HTTP helpers (workspace registration, imports)
            // hand back their connection id in this response header; without
            // exposing it, cross-origin browsers silently drop it and the 200
            // response is misread as a failure ("http 200 from app-server").
            .expose_headers([
                axum::http::header::HeaderName::from_static("x-app-server-connection-id"),
            ])
            .allow_private_network(true);
        router.layer(cors)
    } else {
        router
    }
}
