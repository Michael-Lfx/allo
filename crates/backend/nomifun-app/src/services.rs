//! Shared application services for dependency injection.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nomifun_ai_agent::{
    AcpSessionSyncService, AcpSkillManager, AgentFactoryDeps, AgentRegistry, AgentRuntimeRegistry,
    InMemoryAgentRuntimeRegistry, ManagedExtractMode, build_agent_factory,
};
use nomifun_api_types::{GatewayMcpConfig, RequirementMcpConfig, RuntimeCapabilities};
use nomifun_auth::{
    AuthPolicy, CompanionTokenValidator, CookieConfig, JwtService, QrTokenStore, resolve_jwt_secret,
};
use nomifun_common::OnConversationDelete;
use nomifun_conversation::runtime_state::ConversationRuntimeStateService;
use nomifun_conversation::{
    ExecutionConversationBoundary, RepositoryExecutionConversationBoundary,
};
use nomifun_db::{
    Database, IAcpSessionRepository, IAgentMetadataRepository, ICompanionTokenRepository,
    IConversationRepository, IMcpServerRepository, IOAuthClientRegistrationRepository,
    IOAuthTokenRepository, IProviderModelRepository,
    IProviderRepository, IUserRepository, SqliteAcpSessionRepository, SqliteAgentMetadataRepository,
    SqliteCompanionTokenRepository, SqliteConversationRepository, SqliteMcpServerRepository,
    SqliteOAuthClientRegistrationRepository, SqliteOAuthTokenRepository,
    SqliteProviderModelRepository, SqliteProviderRepository, SqliteRemoteAgentRepository,
    SqliteSettingsRepository, SqliteSkillDiscoveryRepository, SqliteTerminalRepository,
    SqliteUserRepository,
};
use nomifun_db::{IClientPreferenceRepository, SqliteClientPreferenceRepository};
use nomifun_realtime::{BroadcastEventBus, EventBroadcaster, WebSocketManager};
use nomifun_terminal::{TerminalEventEmitter, TerminalLifecycleServer, TerminalService};

use crate::config::{AppConfig, load_or_create_data_encryption_key};

/// 学习结算入账桥（j05 统一账）：[`nomifun_learning::CompanionXpSink`] 的
/// 生产实现——转发到 companion 服务，由 store 层按事件 id 幂等去重（重复
/// 结算事件绝不二次入账），入账对象 = 生效默认伙伴（花名册空 = 滞后容忍，
/// 返回成功让学习账继续走）。
#[cfg(feature = "runtime")]
struct LearningCompanionXpBridge {
    companions: Arc<nomifun_companion::CompanionService>,
}

#[cfg(feature = "runtime")]
#[async_trait::async_trait]
impl nomifun_learning::CompanionXpSink for LearningCompanionXpBridge {
    async fn grant_learning_xp(
        &self,
        event_id: &str,
        delta_xp: i64,
    ) -> Result<(), nomifun_common::AppError> {
        self.companions
            .grant_learning_xp(event_id, delta_xp)
            .await
            .map(|_granted| ())
    }
}

fn require_utf8_executable_path(path: &std::path::Path) -> anyhow::Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        anyhow::anyhow!(
            "backend executable path is not valid Unicode; refusing to configure child-process bridges or lifecycle hooks: {path:?}"
        )
    })
}

#[cfg(feature = "browser-use")]
struct BrowserPlatformTasks {
    sweep: tokio::task::JoinHandle<()>,
    events: tokio::task::JoinHandle<()>,
    telemetry: tokio::task::JoinHandle<()>,
}

#[cfg(feature = "browser-use")]
impl Drop for BrowserPlatformTasks {
    fn drop(&mut self) {
        self.sweep.abort();
        self.events.abort();
        self.telemetry.abort();
    }
}

#[cfg(feature = "browser-use")]
fn browser_resource_telemetry_from_measurements(
    total_memory_bytes: u64,
    available_memory_bytes: u64,
    logical_cpus: Option<usize>,
    chromium_rss_bytes: Option<u64>,
    host_rss_by_process_id: std::collections::HashMap<u32, u64>,
    cpu_usage_percent: Option<f32>,
) -> nomifun_browser_platform::ResourceTelemetry {
    nomifun_browser_platform::ResourceTelemetry {
        total_memory_bytes,
        available_memory_bytes,
        logical_cpus: logical_cpus.unwrap_or(0),
        chromium_rss_bytes: chromium_rss_bytes.unwrap_or(0),
        cpu_pressure: cpu_usage_percent
            .map(browser_cpu_pressure_from_percent)
            .unwrap_or(0.0),
        // No cross-platform GPU collector is wired yet. Keep this explicitly
        // unknown instead of deriving a misleading approximation.
        gpu_pressure: None,
        host_rss_by_process_id,
    }
}

#[cfg(feature = "browser-use")]
fn browser_cpu_pressure_from_percent(cpu_usage_percent: f32) -> f64 {
    let pressure = f64::from(cpu_usage_percent) / 100.0;
    if pressure.is_finite() {
        pressure.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(feature = "browser-use")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct BrowserStartupPreferences {
    display_mode: &'static str,
    source: String,
    full_power: bool,
    persistent_login: bool,
}

#[cfg(feature = "browser-use")]
impl Default for BrowserStartupPreferences {
    fn default() -> Self {
        Self {
            // New installs default to truly silent Agent browsing: routine
            // Browser Use launches Chromium `--headless=new` and never opens
            // an operating-system window. A user may explicitly choose the
            // `external` default-visible policy in Settings; the removed
            // embedded viewer is never selected as a presentation surface.
            display_mode: "headless",
            source: "system".to_owned(),
            full_power: false,
            persistent_login: true,
        }
    }
}

/// Resolve the trusted application-level browser visibility policy.
///
/// The two supported values are user preferences, not Agent capabilities:
/// `headless` (default) keeps routine Primary work invisible; `external` is a
/// user's explicit choice to launch the Primary Host with a visible window.
/// Version 2 makes an external window an explicitly user-selected policy.
/// Any pre-versioned value (including a historical `external` value inferred
/// from the removed `silent=false` setting) is migrated once to `headless`.
/// Once the v2 marker is present, either valid user choice is preserved.
/// Missing or malformed v2 state fails closed to `headless` and is repaired.
#[cfg(feature = "browser-use")]
fn resolve_browser_display_mode(
    display_mode: Option<&str>,
    policy_version: Option<&str>,
) -> (&'static str, bool) {
    let is_current_version = policy_version
        .map(|value| value.trim().trim_matches('"') == BROWSER_DISPLAY_MODE_POLICY_VERSION)
        .unwrap_or(false);
    if !is_current_version {
        return ("headless", true);
    }

    match display_mode.map(|value| value.trim().trim_matches('"')) {
        Some("headless") => ("headless", false),
        Some("external") => ("external", false),
        _ => ("headless", true),
    }
}

#[cfg(feature = "browser-use")]
pub(crate) const BROWSER_DISPLAY_MODE_PREF_KEY: &str = "agent.browserUse.displayMode";
#[cfg(feature = "browser-use")]
pub(crate) const BROWSER_DISPLAY_MODE_VERSION_PREF_KEY: &str =
    "agent.browserUse.displayModeVersion";
#[cfg(feature = "browser-use")]
pub(crate) const BROWSER_DISPLAY_MODE_POLICY_VERSION: &str = "2";

#[cfg(feature = "browser-use")]
const BROWSER_STARTUP_PREFERENCE_KEYS: [&str; 5] = [
    BROWSER_DISPLAY_MODE_PREF_KEY,
    BROWSER_DISPLAY_MODE_VERSION_PREF_KEY,
    "agent.browserUse.source",
    "agent.browserUse.fullPower",
    "agent.browserUse.persistentLogin",
];

#[cfg(feature = "browser-use")]
async fn load_browser_startup_preferences<R>(
    preference_repo: &R,
) -> BrowserStartupPreferences
where
    R: IClientPreferenceRepository + ?Sized,
{
    let preferences = match preference_repo
        .get_by_keys(&BROWSER_STARTUP_PREFERENCE_KEYS)
        .await
    {
        Ok(preferences) => preferences,
        Err(error) => {
            // A read failure is not the same as a fresh install. Keep the
            // fail-safe silent runtime default, but do not persist while the
            // authoritative preference store is unavailable.
            tracing::warn!(
                %error,
                "could not read persisted browser startup preferences; using fail-safe defaults without migration"
            );
            return BrowserStartupPreferences::default();
        }
    };

    let preference = |key: &str| {
        preferences
            .iter()
            .find(|row| row.key == key)
            .map(|row| row.value.as_str())
    };
    let (display_mode, persist_display_mode) = resolve_browser_display_mode(
        preference(BROWSER_DISPLAY_MODE_PREF_KEY),
        preference(BROWSER_DISPLAY_MODE_VERSION_PREF_KEY),
    );

    if persist_display_mode {
        // Persist only after a successful read. Mode plus marker form one
        // lineage boundary: a later explicit v2 choice is preserved, while
        // pre-v2 state cannot silently re-enable an operating-system window.
        let serialized =
            serde_json::to_string(display_mode).expect("browser display mode is static JSON");
        if let Err(error) = preference_repo
            .upsert_batch(&[
                (BROWSER_DISPLAY_MODE_PREF_KEY, serialized.as_str()),
                (
                    BROWSER_DISPLAY_MODE_VERSION_PREF_KEY,
                    BROWSER_DISPLAY_MODE_POLICY_VERSION,
                ),
            ])
            .await
        {
            tracing::warn!(
                %error,
                "could not persist migrated browser display mode"
            );
        }
    }

    BrowserStartupPreferences {
        display_mode,
        source: preference("agent.browserUse.source")
            .map(|value| value.trim().trim_matches('"').to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "system".to_owned()),
        full_power: preference("agent.browserUse.fullPower")
            .map(|value| value.trim().trim_matches('"') == "true")
            .unwrap_or(false),
        persistent_login: preference("agent.browserUse.persistentLogin")
            .map(|value| value.trim().trim_matches('"') != "false")
            .unwrap_or(true),
    }
}

#[cfg(feature = "browser-use")]
fn primary_host_is_headful(display_mode: &str) -> bool {
    // The trusted application-level preference is the only input that can
    // make the Primary Host launch visible; Agent tool JSON, lane names and
    // request parameters have no path into this policy. Non-Primary Hosts
    // stay headless regardless, and explicit foregrounding remains a separate
    // trusted Host transition owned by the Hub.
    display_mode == "external"
}

#[cfg(feature = "browser-use")]
fn browser_process_tree_rss<I>(
    root_pids: &[u32],
    processes: I,
) -> (
    Option<u64>,
    std::collections::HashMap<u32, u64>,
)
where
    I: IntoIterator<Item = (u32, Option<u32>, u64)>,
{
    use std::collections::{HashMap, HashSet};

    if root_pids.is_empty() {
        return (None, HashMap::new());
    }

    let mut rss_by_pid = HashMap::new();
    let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, parent_pid, rss_bytes) in processes {
        rss_by_pid.insert(pid, rss_bytes);
        if let Some(parent_pid) = parent_pid {
            children_by_parent.entry(parent_pid).or_default().push(pid);
        }
    }

    let mut total_visited = HashSet::new();
    let mut host_rss_by_process_id = HashMap::new();
    let mut total_rss_bytes = 0_u64;
    for root_pid in root_pids.iter().copied().collect::<HashSet<_>>() {
        let mut pending = vec![root_pid];
        let mut host_visited = HashSet::new();
        let mut host_measured = false;
        let mut host_rss_bytes = 0_u64;
        while let Some(pid) = pending.pop() {
            if !host_visited.insert(pid) {
                continue;
            }
            if let Some(rss_bytes) = rss_by_pid.get(&pid) {
                host_measured = true;
                host_rss_bytes = host_rss_bytes.saturating_add(*rss_bytes);
                if total_visited.insert(pid) {
                    total_rss_bytes = total_rss_bytes.saturating_add(*rss_bytes);
                }
            }
            if let Some(children) = children_by_parent.get(&pid) {
                pending.extend(children.iter().copied());
            }
        }
        if host_measured {
            host_rss_by_process_id.insert(root_pid, host_rss_bytes);
        }
    }

    (
        (!total_visited.is_empty()).then_some(total_rss_bytes),
        host_rss_by_process_id,
    )
}

#[cfg(feature = "browser-use")]
const BROWSER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

type BrowserShutdownResult = Result<(), Arc<str>>;

struct BrowserShutdownFlight {
    result: tokio::sync::watch::Receiver<Option<BrowserShutdownResult>>,
}

impl BrowserShutdownFlight {
    fn new(result: tokio::sync::watch::Receiver<Option<BrowserShutdownResult>>) -> Self {
        Self { result }
    }

    async fn wait(&self) -> BrowserShutdownResult {
        let mut result = self.result.clone();
        loop {
            if let Some(result) = result.borrow().clone() {
                return result;
            }
            if result.changed().await.is_err() {
                return Err(Arc::from(
                    "managed browser platform shutdown worker ended without publishing a result",
                ));
            }
        }
    }
}

#[cfg(feature = "browser-use")]
#[derive(Default)]
struct BrowserShutdownCoordinatorState {
    flight: Option<Arc<BrowserShutdownFlight>>,
    succeeded: bool,
}

/// Process-wide Browser Hub shutdown authority.
///
/// The first caller starts a detached Hub-owned shutdown worker. Every
/// concurrent caller waits on that same flight, and timing out one waiter never
/// drops or cancels the real `hub.shutdown()` future. Success is cached;
/// failures clear the flight so a later caller can retry the Hub's retained
/// cleanup queues.
#[cfg(feature = "browser-use")]
#[derive(Clone)]
pub(crate) struct BrowserShutdownCoordinator {
    hub: Arc<nomifun_browser_platform::BrowserSessionHub>,
    state: Arc<tokio::sync::Mutex<BrowserShutdownCoordinatorState>>,
}

#[cfg(feature = "browser-use")]
impl BrowserShutdownCoordinator {
    fn new(hub: Arc<nomifun_browser_platform::BrowserSessionHub>) -> Self {
        Self {
            hub,
            state: Arc::new(tokio::sync::Mutex::new(
                BrowserShutdownCoordinatorState::default(),
            )),
        }
    }

    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        self.shutdown_with_timeout(BROWSER_SHUTDOWN_TIMEOUT).await
    }

    async fn shutdown_with_timeout(&self, timeout: Duration) -> anyhow::Result<()> {
        let flight = self.current_or_start_flight().await;
        match tokio::time::timeout(timeout, flight.wait()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                self.clear_failed_flight(&flight).await;
                Err(anyhow::anyhow!("{error}"))
            }
            Err(_) => Err(anyhow::anyhow!(
                "managed browser platform shutdown timed out after {}",
                format_duration(timeout)
            )),
        }
    }

    async fn current_or_start_flight(&self) -> Arc<BrowserShutdownFlight> {
        let mut state = self.state.lock().await;
        if state.succeeded {
            let (_tx, rx) = tokio::sync::watch::channel(Some(Ok(())));
            return Arc::new(BrowserShutdownFlight::new(rx));
        }
        if let Some(flight) = state.flight.clone() {
            return flight;
        }

        let (result_tx, result_rx) = tokio::sync::watch::channel(None);
        let flight = Arc::new(BrowserShutdownFlight::new(result_rx));
        state.flight = Some(Arc::clone(&flight));

        let hub = Arc::clone(&self.hub);
        let coordinator_state = Arc::clone(&self.state);
        let active_flight = Arc::clone(&flight);
        tokio::spawn(async move {
            let result = match tokio::spawn(async move { hub.shutdown().await }).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(Arc::from(
                    format!(
                        "managed browser platform shutdown failed ({:?}): {}",
                        error.code, error.message
                    )
                    .into_boxed_str(),
                )),
                Err(error) => Err(Arc::from(
                    format!(
                        "managed browser platform shutdown worker failed (cancelled={}, panic={}): {error}",
                        error.is_cancelled(),
                        error.is_panic()
                    )
                    .into_boxed_str(),
                )),
            };

            // Publish the terminal result before mutating coordinator state.
            // Followers that already hold this flight must observe its exact
            // result even if a failed flight is cleared and a retry starts
            // immediately on another task.
            result_tx.send_replace(Some(result.clone()));
            {
                let mut state = coordinator_state.lock().await;
                if state
                    .flight
                    .as_ref()
                    .is_some_and(|flight| Arc::ptr_eq(flight, &active_flight))
                {
                    if result.is_ok() {
                        state.succeeded = true;
                    } else {
                        state.flight = None;
                    }
                }
            }
        });

        flight
    }

    async fn clear_failed_flight(&self, failed: &Arc<BrowserShutdownFlight>) {
        let mut state = self.state.lock().await;
        if state
            .flight
            .as_ref()
            .is_some_and(|flight| Arc::ptr_eq(flight, failed))
        {
            state.flight = None;
        }
    }
}

#[derive(Default)]
struct BrowserPlatformShutdownState {
    hub: Option<BrowserShutdownStep>,
    flight: Option<Arc<BrowserShutdownFlight>>,
    succeeded: bool,
}

type BrowserShutdownStepFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'static>,
>;

#[derive(Clone)]
struct BrowserShutdownStep {
    label: &'static str,
    run: Arc<dyn Fn() -> BrowserShutdownStepFuture + Send + Sync>,
}

impl BrowserShutdownStep {
    fn new<F, Fut>(label: &'static str, run: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        Self {
            label,
            run: Arc::new(move || Box::pin(run())),
        }
    }

    async fn execute(&self) -> Result<(), String> {
        (self.run)().await
    }
}

struct BrowserPlatformShutdownInner {
    gateway: Option<BrowserShutdownStep>,
    browser_mcp: tokio::sync::Mutex<Option<BrowserShutdownStep>>,
    state: tokio::sync::Mutex<BrowserPlatformShutdownState>,
}

/// Cloneable, process-wide authority for ordered Gateway/Browser shutdown.
///
/// Gateway is always present when startup succeeds, including builds without
/// `browser-use`. Browser-enabled builds add ACP Browser MCP and the Hub. One
/// shared flight first closes every configured ingress in parallel and waits
/// for authoritative quiescence/owner cleanup. Only a fully successful ingress
/// barrier may advance to Hub shutdown. This prevents Hub or DB teardown from
/// racing accepted requests, while a failed flight remains retryable.
#[derive(Clone)]
pub(crate) struct BrowserPlatformShutdown {
    inner: Arc<BrowserPlatformShutdownInner>,
}

impl Default for BrowserPlatformShutdown {
    fn default() -> Self {
        Self::from_steps(None, None)
    }
}

impl BrowserPlatformShutdown {
    #[cfg(all(not(feature = "browser-use"), feature = "gateway"))]
    fn gateway_only(
        gateway: Option<Arc<nomifun_gateway::GatewayMcpServer>>,
    ) -> Self {
        Self::gateway_only_early(gateway)
    }

    #[cfg(feature = "gateway")]
    fn gateway_only_early(
        gateway: Option<Arc<nomifun_gateway::GatewayMcpServer>>,
    ) -> Self {
        let gateway = gateway.map(|server| {
            BrowserShutdownStep::new("Gateway MCP ingress", move || {
                let server = Arc::clone(&server);
                async move { server.wait_for_shutdown().await }
            })
        });
        Self::from_steps(gateway, None)
    }

    #[cfg(feature = "browser-use")]
    async fn set_browser_mcp(
        &self,
        browser_mcp: Option<Arc<crate::browser_mcp_server::BrowserMcpServer>>,
    ) {
        let browser_mcp = browser_mcp.map(|server| {
            BrowserShutdownStep::new("ACP Browser MCP ingress", move || {
                let server = Arc::clone(&server);
                async move { server.stop_and_wait().await }
            })
        });
        self.set_browser_mcp_step(browser_mcp).await;
    }

    fn from_steps(
        gateway: Option<BrowserShutdownStep>,
        browser_mcp: Option<BrowserShutdownStep>,
    ) -> Self {
        Self {
            inner: Arc::new(BrowserPlatformShutdownInner {
                gateway,
                browser_mcp: tokio::sync::Mutex::new(browser_mcp),
                state: tokio::sync::Mutex::new(BrowserPlatformShutdownState::default()),
            }),
        }
    }

    /// Install the Hub shutdown authority before publishing the composed
    /// services. If an ingress-only shutdown raced composition, join that
    /// flight first and reopen the sequence so the newly installed Hub cannot
    /// be skipped by a cached success.
    #[cfg(feature = "browser-use")]
    async fn set_hub_coordinator(&self, coordinator: BrowserShutdownCoordinator) {
        let hub = BrowserShutdownStep::new("Browser Hub", move || {
            let coordinator = coordinator.clone();
            async move {
                coordinator
                    .shutdown()
                    .await
                    .map_err(|error| format!("{error:#}"))
            }
        });
        self.set_hub_step(hub).await;
    }

    #[cfg(feature = "browser-use")]
    async fn set_hub_step(&self, hub: BrowserShutdownStep) {
        loop {
            let active_flight = {
                let mut state = self.inner.state.lock().await;
                if state.succeeded {
                    state.succeeded = false;
                    state.flight = None;
                    state.hub = Some(hub.clone());
                    return;
                }
                match state.flight.clone() {
                    Some(flight) => Some(flight),
                    None => {
                        state.hub = Some(hub.clone());
                        return;
                    }
                }
            };

            let Some(active_flight) = active_flight else {
                unreachable!("Browser platform shutdown flight was checked above");
            };
            if active_flight.wait().await.is_err() {
                self.clear_failed_flight(&active_flight).await;
            }
            // The worker publishes before updating shared state. Yield once so
            // it can cache success or clear failure before this loop rechecks.
            tokio::task::yield_now().await;
        }
    }

    /// Register a newly started Browser MCP ingress without allowing an
    /// already-running or cached shutdown flight to omit it. Startup and
    /// shutdown normally run on one task, but fatal supervisors may initiate
    /// cleanup concurrently; use the same reopen/join protocol as Hub
    /// installation so cleanup success always covers every published ingress.
    async fn set_browser_mcp_step(&self, browser_mcp: Option<BrowserShutdownStep>) {
        loop {
            let active_flight = {
                let mut state = self.inner.state.lock().await;
                if state.succeeded {
                    state.succeeded = false;
                    state.flight = None;
                    *self.inner.browser_mcp.lock().await = browser_mcp.clone();
                    return;
                }
                if state.flight.is_none() {
                    *self.inner.browser_mcp.lock().await = browser_mcp.clone();
                    return;
                }
                state.flight.clone()
            };

            let Some(active_flight) = active_flight else {
                unreachable!("Browser platform shutdown flight was checked above");
            };
            if active_flight.wait().await.is_err() {
                self.clear_failed_flight(&active_flight).await;
            }
            tokio::task::yield_now().await;
        }
    }

    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        let flight = self.current_or_start_flight().await;
        match flight.wait().await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.clear_failed_flight(&flight).await;
                Err(anyhow::anyhow!("{error}"))
            }
        }
    }

    async fn current_or_start_flight(&self) -> Arc<BrowserShutdownFlight> {
        let mut state = self.inner.state.lock().await;
        if state.succeeded {
            let (_tx, rx) = tokio::sync::watch::channel(Some(Ok(())));
            return Arc::new(BrowserShutdownFlight::new(rx));
        }
        if let Some(flight) = state.flight.clone() {
            return flight;
        }

        let (result_tx, result_rx) = tokio::sync::watch::channel(None);
        let flight = Arc::new(BrowserShutdownFlight::new(result_rx));
        state.flight = Some(Arc::clone(&flight));

        let gateway = self.inner.gateway.clone();
        let browser_mcp = self.inner.browser_mcp.lock().await.clone();
        let hub = state.hub.clone();
        let inner = Arc::clone(&self.inner);
        let active_flight = Arc::clone(&flight);
        tokio::spawn(async move {
            let result = match tokio::spawn(run_browser_platform_shutdown(
                gateway,
                browser_mcp,
                hub,
            ))
            .await
            {
                Ok(result) => result,
                Err(error) => Err(Arc::from(
                    format!(
                        "managed browser platform shutdown worker failed (cancelled={}, panic={}): {error}",
                        error.is_cancelled(),
                        error.is_panic()
                    )
                    .into_boxed_str(),
                )),
            };

            // Publish first so every caller already attached to this exact
            // flight observes the same terminal result.
            result_tx.send_replace(Some(result.clone()));
            let mut state = inner.state.lock().await;
            if state
                .flight
                .as_ref()
                .is_some_and(|flight| Arc::ptr_eq(flight, &active_flight))
            {
                if result.is_ok() {
                    state.succeeded = true;
                } else {
                    state.flight = None;
                }
            }
        });

        flight
    }

    async fn clear_failed_flight(&self, failed: &Arc<BrowserShutdownFlight>) {
        let mut state = self.inner.state.lock().await;
        if state
            .flight
            .as_ref()
            .is_some_and(|flight| Arc::ptr_eq(flight, failed))
        {
            state.flight = None;
        }
    }
}

async fn run_browser_platform_shutdown(
    gateway: Option<BrowserShutdownStep>,
    browser_mcp: Option<BrowserShutdownStep>,
    hub: Option<BrowserShutdownStep>,
) -> BrowserShutdownResult {
    let (gateway_result, browser_mcp_result) = tokio::join!(
        await_browser_shutdown_step(gateway),
        await_browser_shutdown_step(browser_mcp)
    );

    let mut ingress_errors = Vec::new();
    if let Err(error) = gateway_result {
        ingress_errors.push(error);
    }
    if let Err(error) = browser_mcp_result {
        ingress_errors.push(error);
    }

    if !ingress_errors.is_empty() {
        // A failed or unconfirmed ingress barrier means an accepted request may
        // still own Hub work. Do not destroy that authority underneath it. The
        // composed flight is cleared by the caller so a later shutdown attempt
        // can rejoin/retry the ingress authorities and only then advance.
        return Err(Arc::from(ingress_errors.join("; ").into_boxed_str()));
    }

    await_browser_shutdown_step(hub)
        .await
        .map_err(|error| Arc::from(error.into_boxed_str()))
}

async fn await_browser_shutdown_step(step: Option<BrowserShutdownStep>) -> Result<(), String> {
    let Some(step) = step else {
        return Ok(());
    };
    let label = step.label;
    match tokio::spawn(async move { step.execute().await }).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("{label} shutdown failed: {error}")),
        Err(error) => Err(format!(
            "{label} shutdown task failed (cancelled={}, panic={}): {error}",
            error.is_cancelled(),
            error.is_panic()
        )),
    }
}

#[cfg(feature = "browser-use")]
fn format_duration(duration: Duration) -> String {
    if duration.subsec_nanos() == 0 {
        if duration.as_secs() > 0 {
            return format!("{} seconds", duration.as_secs());
        }
        return format!("{} milliseconds", duration.as_millis());
    }
    format!("{duration:?}")
}

#[cfg(feature = "browser-use")]
#[derive(Clone, Debug, PartialEq, Eq)]
enum BrowserOrphanRecoveryOutcome {
    Safe { summary: String },
    Degraded { reason: String },
}

#[cfg(feature = "browser-use")]
impl BrowserOrphanRecoveryOutcome {
    fn from_report(report: &nomi_browser_engine::profile::ProfileRecoveryReport) -> Self {
        let summary = report.safety_summary();
        // Resolved markers are never failures: profiles preserved for a live
        // verified owner, terminated orphan trees, removed ephemeral profiles,
        // and cleared stable markers all leave failures/profiles_preserved at
        // zero on every platform. Only genuinely unresolved state (scan or
        // identity-verification or termination or cleanup failures, each of
        // which also preserves the affected profile) degrades fail closed.
        if report.failures == 0 && report.profiles_preserved == 0 {
            Self::Safe { summary }
        } else {
            Self::Degraded {
                reason: format!(
                    "startup orphan recovery was not proven safe ({summary}); Browser functionality is disabled for this process"
                ),
            }
        }
    }

    fn from_join_error(error: &tokio::task::JoinError) -> Self {
        Self::Degraded {
            reason: format!(
                "startup orphan recovery worker failed (cancelled={}, panic={}): {error}; Browser functionality is disabled for this process",
                error.is_cancelled(),
                error.is_panic()
            ),
        }
    }

    fn permits_host_composition(&self) -> bool {
        matches!(self, Self::Safe { .. })
    }

    fn is_safe(&self) -> bool {
        self.permits_host_composition()
    }
}

#[cfg(feature = "browser-use")]
fn persisted_identity_seed_coverage() -> nomifun_browser_platform::SnapshotCoverage {
    nomifun_browser_platform::SnapshotCoverage::cookies_only()
}

#[cfg(feature = "browser-use")]
fn sample_browser_resources(
    system: &mut sysinfo::System,
    root_pids: &[u32],
    cpu_usage_percent: Option<f32>,
) -> nomifun_browser_platform::ResourceTelemetry {
    system.refresh_memory();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_memory(),
    );
    let (chromium_rss_bytes, host_rss_by_process_id) = browser_process_tree_rss(
        root_pids,
        system.processes().values().map(|process| {
            (
                process.pid().as_u32(),
                process.parent().map(|pid| pid.as_u32()),
                process.memory(),
            )
        }),
    );
    browser_resource_telemetry_from_measurements(
        system.total_memory(),
        system.available_memory(),
        std::thread::available_parallelism()
            .ok()
            .map(std::num::NonZeroUsize::get),
        chromium_rss_bytes,
        host_rss_by_process_id,
        cpu_usage_percent,
    )

}

#[cfg(feature = "browser-use")]
use crate::browser_inventory_events::{BROWSER_INVENTORY_EVENT_NAME, browser_inventory_resync_event};

#[cfg(feature = "browser-use")]
async fn forward_browser_inventory_events(
    mut receiver: tokio::sync::broadcast::Receiver<
        nomifun_browser_platform::BrowserInventoryEvent,
    >,
    event_bus: Arc<BroadcastEventBus>,
    ws_manager: Arc<WebSocketManager>,
    installation_owner: Arc<str>,
) {
    use nomifun_api_types::WebSocketMessage;
    use nomifun_realtime::UserEventSink;
    use tokio::sync::broadcast::error::RecvError;

    loop {
        let event = match receiver.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "browser inventory realtime forwarder lagged");
                // Hub events are user-scoped, but Tokio only reports a count
                // for discarded entries, not their audiences. The invalidation
                // contains no inventory data, so safely send it to every
                // connection; each client refreshes its own authenticated
                // snapshot. Deliver directly to the socket manager so the
                // signal cannot be dropped by the same intermediate bus.
                ws_manager.broadcast_all(browser_inventory_resync_event(skipped));
                continue;
            }
            Err(RecvError::Closed) => break,
        };
        let audience = event
            .user_id
            .as_deref()
            .unwrap_or(installation_owner.as_ref());
        let payload = serde_json::json!({
            "sequence": event.sequence,
            "change_kind": event.change_kind,
            "lane_id": event.lane_id,
            "conversation_id": event.conversation_id,
            "at_ms": event.at_ms,
        });
        event_bus.send_to_user(
            audience,
            WebSocketMessage::new(BROWSER_INVENTORY_EVENT_NAME, payload.clone()),
        );
        if matches!(
            event.change_kind.as_str(),
            "lane_created"
                | "lane_running"
                | "lane_failed"
                | "lane_stopping"
                | "lane_closed"
                | "platform_stopped"
        ) {
            event_bus.send_to_user(
                audience,
                WebSocketMessage::new("browser.lifecycle.changed", payload),
            );
        }
    }
}

/// Runtime Host capability is authoritative even when Cargo feature
/// unification compiles managed-search into non-desktop hosts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppHostCapabilities {
    pub managed_search: bool,
    pub managed_extract: ManagedExtractMode,
    pub runtime_capabilities: RuntimeCapabilities,
}

impl AppHostCapabilities {
    pub const fn desktop() -> Self {
        Self {
            managed_search: true,
            managed_extract: ManagedExtractMode::EvidenceBacked,
            runtime_capabilities: RuntimeCapabilities::desktop(),
        }
    }

    /// Resolve the Desktop rollout override. The evidence-backed profile is
    /// enabled by default after the completed Desktop acceptance; malformed
    /// values fail closed and `off` remains the emergency rollback.
    pub fn desktop_runtime() -> Self {
        let raw = std::env::var("NOMIFUN_MANAGED_FETCH_MODE").ok();
        let managed_extract = managed_extract_mode_from_override(raw.as_deref());
        match raw.as_deref().map(str::trim) {
            Some(value) if value.is_empty() => {
                tracing::warn!(
                    target: "managed_search",
                    resolution = "disabled",
                    reason = "blank_managed_fetch_mode",
                    "blank managed fetch mode; keeping Desktop extraction disabled"
                );
            }
            Some(value)
                if !value.eq_ignore_ascii_case("off")
                    && !value.eq_ignore_ascii_case("evidence-backed") =>
            {
                tracing::warn!(
                    target: "managed_search",
                    resolution = "disabled",
                    reason = "invalid_managed_fetch_mode",
                    "invalid managed fetch mode; keeping Desktop extraction disabled"
                );
            }
            _ => {}
        }
        tracing::info!(
            target: "managed_search",
            managed_extract_mode = ?managed_extract,
            "resolved Desktop managed fetch mode"
        );
        Self {
            managed_search: true,
            managed_extract,
            runtime_capabilities: RuntimeCapabilities::desktop(),
        }
    }
}

fn managed_extract_mode_from_override(raw: Option<&str>) -> ManagedExtractMode {
    match raw.map(str::trim) {
        None => ManagedExtractMode::EvidenceBacked,
        Some(value) if value.eq_ignore_ascii_case("evidence-backed") => {
            ManagedExtractMode::EvidenceBacked
        }
        Some(value) if value.eq_ignore_ascii_case("off") => ManagedExtractMode::Disabled,
        _ => ManagedExtractMode::Disabled,
    }
}

#[cfg(feature = "managed-search")]
fn resolve_managed_web_binding<M, D>(
    enabled: bool,
    managed_extract: ManagedExtractMode,
    managed_factory: M,
    ddg_factory: D,
) -> (
    Option<nomifun_ai_agent::ManagedWebHandle>,
    nomifun_ai_agent::SearchProviderBinding,
    nomifun_ai_agent::ExtractCoordinatorBinding,
)
where
    M: FnOnce(ManagedExtractMode) -> Result<nomifun_ai_agent::ManagedWebHandle, String>,
    D: FnOnce() -> Result<nomifun_ai_agent::ManagedWebHandle, String>,
{
    if !enabled {
        if managed_extract != ManagedExtractMode::Disabled {
            tracing::warn!(
                target: "managed_search",
                managed_extract_requested = true,
                managed_search_enabled = false,
                resolution = "local_default",
                reason = "unsupported_capability_combination",
                "managed extract requested without managed search; using local extraction"
            );
        }
        return (
            None,
            nomifun_ai_agent::SearchProviderBinding::DefaultDdg,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault,
        );
    }

    match managed_factory(managed_extract) {
        Ok(handle) => {
            let binding = nomifun_ai_agent::SearchProviderBinding::Provided(handle.search_provider());
            let extract = handle
                .extract_coordinator()
                .map(nomifun_ai_agent::ExtractCoordinatorBinding::Provided)
                .unwrap_or(nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault);
            (Some(handle), binding, extract)
        }
        Err(error) => {
            tracing::warn!(
                target: "managed_search",
                error_class = "managed_initialization",
                error = %error,
                "managed search initialization failed; falling back to DuckDuckGo"
            );
            match ddg_factory() {
                Ok(handle) => {
                    let binding = nomifun_ai_agent::SearchProviderBinding::Provided(handle.search_provider());
                    (
                        Some(handle),
                        binding,
                        nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault,
                    )
                }
                Err(error) => {
                    tracing::warn!(
                        target: "managed_search",
                        error_class = "ddg_initialization",
                        error = %error,
                        "DuckDuckGo initialization failed; web_search disabled"
                    );
                    (
                        None,
                        nomifun_ai_agent::SearchProviderBinding::Disabled,
                        nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault,
                    )
                }
            }
        }
    }
}

pub struct AppServices {
    pub database: Database,
    /// Present only when the process owns the canonical OS server lock for the
    /// exact data directory backing `database`. Boot orphan reconciliation is
    /// forbidden without this retained authority.
    pub(crate) _boot_reconciliation_authority:
        Option<crate::bootstrap::BootServerLockAuthority>,
    /// Process-local barrier covering Provider lifecycle operations that span
    /// SQLite and JSON side stores (companions).
    pub provider_lifecycle: nomifun_common::SharedProviderLifecycleBarrier,
    /// Canonical owner of every installation-scoped resource. Resolved once
    /// through `installation_identity` at boot; usernames are mutable display
    /// data and must never be used as an authorization identity.
    pub authoritative_user_id: Arc<str>,
    pub jwt_service: Arc<JwtService>,
    pub user_repo: Arc<dyn IUserRepository>,
    /// Per-companion Remote front-door token store (SHA-256 hashes).
    pub companion_token_repo: Arc<dyn ICompanionTokenRepository>,
    /// In-memory validator mapping token -> companion_id (hot-swapped on mint/revoke).
    pub companion_token_validator: Arc<CompanionTokenValidator>,
    /// Provider repository (exposed for the mint-time model-availability guard).
    pub provider_repo: Arc<dyn IProviderRepository>,
    /// Unified loopback supply for NomiFun's managed free models. It is
    /// absent when the default-off free-model feature gate is disabled.
    pub managed_model_service: Option<Arc<nomifun_system::ManagedModelService>>,
    /// Keeps the authenticated loopback OpenAI-compatible listener alive.
    pub(crate) _managed_model_server: Option<nomifun_system::ManagedModelServer>,
    /// Keeps the immediate + periodic managed catalog refresh loop alive.
    pub(crate) _managed_model_refresh_task: Option<nomifun_system::ManagedModelRefreshTask>,
    /// Holds the local Herdsman status pipe and projects its running models.
    pub(crate) _herdsman_connection: nomifun_system::HerdsmanConnection,
    /// Authoritative per-model catalog rows (capability profiles + health;
    /// the multimodal model hub reads/writes these).
    pub provider_model_repo: Arc<dyn IProviderModelRepository>,
    pub cookie_config: Arc<CookieConfig>,
    pub qr_token_store: Arc<QrTokenStore>,
    pub ws_manager: Arc<WebSocketManager>,
    pub event_bus: Arc<BroadcastEventBus>,
    pub agent_runtime_registry: Arc<dyn AgentRuntimeRegistry>,
    #[cfg(feature = "managed-search")]
    pub(crate) managed_web: Option<nomifun_ai_agent::ManagedWebHandle>,
    pub conversation_runtime_state: Arc<ConversationRuntimeStateService>,
    /// Same instance as `agent_runtime_registry`, exposed through the
    /// `OnConversationDelete` trait so `ConversationService::with_delete_hook`
    /// can wire it up. Optional because tests construct `AppServices` with a
    /// mock `agent_runtime_registry` that does not implement the trait.
    pub runtime_registry_delete_hook: Option<Arc<dyn OnConversationDelete>>,
    pub agent_registry: Arc<AgentRegistry>,
    pub conversation_repo: Arc<dyn IConversationRepository>,
    /// One mandatory Conversation↔Execution authority shared by every
    /// production ConversationService instance. Keeping it in AppServices
    /// makes incomplete module-specific assembly impossible.
    pub execution_conversation_boundary: Arc<dyn ExecutionConversationBoundary>,
    /// Singleton requirement service (shares its repo + WS emitter with the
    /// nomi native-tool sink). The router state attaches a `ConversationService`
    /// to a clone of this for AutoWork config persistence. Absent in the
    /// `store-core` profile, which hosts no Requirements runtime.
    #[cfg(feature = "runtime")]
    pub requirement_service: Arc<nomifun_requirement::RequirementService>,
    /// Late-bound OS/system toast sink. Empty until a desktop (or future web)
    /// host attaches a platform notifier; webhooks are independent of this slot.
    pub system_notifier_slot: Arc<nomifun_notify::SystemNotifierSlot>,
    /// Singleton terminal service: owns the live PTYs (one in-memory map). Shared
    /// so the AutoWork runner drives the SAME PTYs the terminal routes
    /// created (a fresh instance would have an empty live map).
    pub terminal_service: Arc<TerminalService>,
    /// Process-level SSH connection pool: host book + live links. Shared by the
    /// agent factory, host-book routes, and conversation-delete cascade.
    pub ssh_pool: nomifun_ssh::SshConnectionPool,
    /// Desktop meeting sessions (L1) + live capture runtime (E1 start pipeline).
    pub meeting_service: nomifun_audio::MeetingSessionService,
    pub meeting_runtime: Arc<nomifun_audio::MeetingRuntime>,
    /// Agent listen windows (P4 A2) shared by HTTP + meeting tools.
    pub meeting_listen: Arc<nomifun_audio::MeetingListenService>,
    /// Fan-out `meeting:event` → `UserEventSink` (retained so Drop aborts it).
    pub(crate) _meeting_event_fanout: tokio::task::JoinHandle<()>,
    /// Feed `SegmentUpserted` into listen windows (retained so Drop aborts it).
    pub(crate) _meeting_listen_fanout: tokio::task::JoinHandle<()>,
    /// LAN robot gateway: device registry, live status, tool registry, loopback
    /// MCP front and the speech stack. `None` when the registry could not be
    /// loaded — every robot entry point is then simply absent, which is a better
    /// failure than refusing to boot the desktop over a robot file. The accept
    /// loop is attached during router assembly, where the `ConversationService`
    /// the sessions dispatch through exists.
    #[cfg(feature = "runtime")]
    pub robot: Option<Arc<crate::robot_wiring::RobotServices>>,
    pub acp_session_sync: Arc<AcpSessionSyncService>,
    /// Raw JWT secret string, used only for authentication/session signing.
    pub jwt_secret_raw: String,
    /// Persistent AES-256-GCM key for encrypted app data.
    pub encryption_key: [u8; 32],
    pub data_dir: PathBuf,
    pub work_dir: PathBuf,
    pub work_dir_is_cli_override: bool,
    /// Explicit agent-store config path (or `None` in tests / when default
    /// default-marketplace auto-registration is disabled).
    pub agent_store_config_path: Option<PathBuf>,
    /// Host-owned global tool policy, resolved **once at startup** from the
    /// agent-store config file's `[tools]` table (`20-tool-injection-policy.zh.md`).
    /// Per the file's own contract this is a launch-time policy: a later
    /// `config/set` write takes effect on the next start, exactly like
    /// `[memory].distill_enabled`. Every host that does not opt in carries
    /// [`nomifun_api_types::NomiToolPolicy::default`], which constrains nothing.
    pub tool_policy: nomifun_api_types::NomiToolPolicy,
    /// The host's `[connector_proxy]` policy, resolved once at startup (doc `24`
    /// §5.1, doc `26`).
    ///
    /// Fail-closed at the table: every host that does not declare
    /// `[connector_proxy]` carries
    /// [`nomifun_app_server::agent_store::ConnectorProxyPolicy::deny_all`], so
    /// the call proxy is off unless an operator turned it on. Inside a table
    /// that *is* on, `allow` narrows and `deny` subtracts — an absent `allow`
    /// lets the enabled connectors through (doc `26` §4).
    pub connector_proxy_policy: nomifun_app_server::agent_store::ConnectorProxyPolicy,
    /// The host's `[expert_export]` gate, resolved once at startup (doc `32`
    /// §6.2).
    ///
    /// Fail-**open** at the table: every host that does not declare
    /// `[expert_export]` carries
    /// [`nomifun_app_server::agent_store::ExpertExportPolicy::allow_all`],
    /// because this table only subtracts. `enabled = false` is the operator's
    /// opt-out; `deny` subtracts individual ids.
    pub expert_export_policy: nomifun_app_server::agent_store::ExpertExportPolicy,
    /// The raw `--adopt-store-mcp-declarations` flag the resolved
    /// `mcp_declarations` below came from.
    ///
    /// Kept as the flag rather than re-derived from `mcp_declarations`: "adopted
    /// a file that declares nothing" and "never looked at the file" both resolve
    /// to nothing declared, but only one of them makes the declaration file
    /// meaningful on this host.
    pub adopt_store_mcp_declarations: bool,
    /// Host-owned MCP server declarations, resolved **once at startup** from
    /// `mcp.json` next to the agent-store config file (`20` §7.9 / `21` D14).
    /// Same launch-time contract as `tool_policy`; every host that does not opt
    /// in carries the empty default, which declares nothing.
    pub mcp_declarations: nomifun_api_types::NomiMcpDeclarations,
    pub runtime_capabilities: RuntimeCapabilities,
    /// Authentication policy (single source of truth, replaces `local: bool`).
    pub auth_policy: AuthPolicy,
    /// Per-boot secret the desktop's own webview presents to be trusted as the
    /// local client. Only `Some` under `AuthPolicy::TrustLocalToken`.
    pub local_trust_secret: Option<Arc<str>>,
    pub app_version: String,
    /// Resolved skill paths. Shared with the `ConversationService` for
    /// snapshot resolution at create time.
    pub skill_paths: Arc<nomifun_extension::SkillPaths>,
    /// Process-private Requirement MCP issuer (port, root secret, binary path).
    /// It is non-serializable; only per-session child capabilities leave the
    /// main process. `None` when the server failed to start. Its presence drives
    /// `AutoWorkRunnerDeps::requirement_mcp_enabled` so the ACP verdict gate stays
    /// in lock-step with whether the declaration tools are actually injected.
    #[cfg(feature = "runtime")]
    pub requirement_mcp_config: Option<RequirementMcpConfig>,
    /// Requirement MCP server instance kept alive for the app lifetime.
    #[cfg(feature = "runtime")]
    pub(crate) _requirement_mcp_server: Option<nomifun_requirement::RequirementMcpServer>,
    /// Process-private Platform Gateway issuer (port, root secret, binary path,
    /// installation owner). It is non-serializable; only short-lived signed
    /// child capabilities leave the main process. `None` when the server failed
    /// to start, so Agent sessions simply lack the `nomi_*` tools.
    pub gateway_mcp_config: Option<GatewayMcpConfig>,
    /// Platform Gateway MCP server instance kept alive for the app lifetime.
    /// Its deps are late-wired from `create_router` via
    /// [`AppServices::inject_gateway_deps`] once the module services exist.
    #[cfg(feature = "gateway")]
    pub(crate) _gateway_mcp_server: Option<Arc<nomifun_gateway::GatewayMcpServer>>,
    /// Knowledge MCP server instance kept alive for the app lifetime. Its
    /// presence (surfaced to the agent factory as `knowledge_mcp_config`) gates
    /// scoped knowledge tool injection into ACP sessions that have bound bases.
    /// Its root issuer stays in-process; child capabilities independently scope
    /// search/read/write. `None` when startup fails (graceful degradation).
    pub(crate) _knowledge_mcp_server: Option<nomifun_knowledge::KnowledgeMcpServer>,
    /// Singleton companion service (nomi desktop companion). Built before the agent
    /// factory so the factory can register the companion memory tools for
    /// companion_session conversations; the router reuses this same instance.
    #[cfg(feature = "runtime")]
    pub companion_service: Arc<nomifun_companion::CompanionService>,
    /// Wallpaper scene library (disk + HTTP). Independent of CSS skins.
    pub appearance_service: Arc<nomifun_appearance::AppearanceService>,
    /// 客服独立域 CRUD service (agents / notes / bindings).
    #[cfg(feature = "runtime")]
    pub customer_service_service: Arc<nomifun_customer_service::CustomerServiceService>,
    /// 客服无状态并发回合执行器 (channel seam target).
    #[cfg(feature = "runtime")]
    pub cs_dialogue_engine: Arc<nomifun_customer_service::CsDialogueEngine>,
    /// Singleton 创意工坊 (Creative Workshop) service — canvas/asset CRUD +
    /// on-disk canvas docs / asset binaries under `{data_dir}/workshop/`. Shared
    /// by the `/api/workshop/*` routes.
    pub workshop_service: Arc<nomifun_workshop::WorkshopService>,
    /// Singleton 生成引擎 (creation) service — the media generation task queue
    /// behind the workshop canvas. Shared by the `/api/creation/*` routes.
    pub creation_service: Arc<nomifun_creation::CreationService>,
    /// Singleton unified multimodal invoke layer (P1 redesign): catalog
    /// resolution + protocol adapters over the shared proxy-aware HTTP client.
    /// Shared by `/api/tts` today; later tasks (media/probe rewiring) reuse it.
    pub model_invoke_service: Arc<nomifun_model_invoke::ModelInvokeService>,
    /// Singleton knowledge service (knowledge base platform). Shared between
    /// the `/api/knowledge/*` routes and the `ConversationService`, which
    /// mounts bound bases into session workspaces at task start.
    pub knowledge_service: Arc<nomifun_knowledge::KnowledgeService>,
    /// Domain-neutral courses, learner progress, mastery and review scheduling.
    pub learning_service: Arc<nomifun_learning::LearningService>,
    /// Local user interest (POI) topic store and settings.
    pub poi_service: Arc<nomifun_poi::PoiService>,
    /// De-identified insights contribution pipeline.
    pub insights_service: Arc<nomifun_insights::InsightsService>,
    /// Flowy media generation settings, credits, and workflow history.
    #[cfg(feature = "runtime")]
    pub media_service: Arc<nomifun_media::MediaApiService>,
    /// ViMax video-generation sessions / plan / render.
    #[cfg(feature = "runtime")]
    pub vimax_service: Arc<nomifun_vimax::VimaxApiService>,
    /// News briefing sessions (cited beats; not a ViMax workflow).
    #[cfg(feature = "runtime")]
    pub briefing_service: Arc<nomifun_briefing::BriefingApiService>,
    /// Video-generation Canvas mode (open-ai-canvas port) — independent of Workshop.
    #[cfg(feature = "runtime")]
    pub video_canvas_service: Arc<nomifun_canvas::CanvasService>,
    /// Flowy cloud account (email OTP login, whoami).
    pub cloud_service: Arc<nomifun_cloud::CloudService>,
    /// The process-wide browser authority. Browser-capable hosts inject one
    /// Hub at the composition root; routes and every agent transport reuse it.
    /// `None` is an explicit unsupported/degraded state and never triggers a
    /// handler-local Chromium launch.
    #[cfg(feature = "browser-use")]
    pub browser_session_hub: Option<Arc<nomifun_browser_platform::BrowserSessionHub>>,
    /// Ordered, cloneable Gateway/Browser shutdown authority used by every
    /// process entry point. It exists in builds without `browser-use` because
    /// the Platform Gateway is unconditional and must quiesce before the DB.
    pub(crate) browser_platform_shutdown: BrowserPlatformShutdown,
    /// One-shot bridge shared with the already-built Agent factory. Installing
    /// the Hub-backed provider here makes Native Nomi use the exact same
    /// process-wide Hub as HTTP management, Gateway, ACP, and knowledge fetching.
    #[cfg(feature = "browser-use")]
    _browser_lane_provider_slot:
        nomifun_ai_agent::BrowserLaneClientProviderSlot,
    /// Late-wired host-backed `nomi_delegate` provider, shared with the already
    /// built Agent factory. The Agent Execution facade does not exist yet when
    /// the factory is built, so the composition root installs this afterwards
    /// (`router::state::build_agent_execution_engine`). A host that never
    /// installs one simply exposes no host-backed delegate.
    pub delegate_sink_provider_slot:
        nomifun_ai_agent::factory::delegate::DelegateSinkProviderSlot,
    /// Keeps the authenticated ACP browser loopback proxy alive. Its issuer is
    /// process-private; child runtimes receive only scoped capabilities.
    #[cfg(feature = "browser-use")]
    pub(crate) _browser_mcp_server: Option<Arc<crate::browser_mcp_server::BrowserMcpServer>>,
    /// Owns the Hub lifecycle sweep and user-scoped realtime forwarding loops.
    /// Dropping AppServices aborts both loops instead of detaching them.
    #[cfg(feature = "browser-use")]
    _browser_platform_tasks: Option<BrowserPlatformTasks>,
}

pub(crate) struct RetainedAppServicesStartupError {
    services: AppServices,
    error: anyhow::Error,
}

impl RetainedAppServicesStartupError {
    fn new(services: AppServices, error: anyhow::Error) -> Self {
        Self { services, error }
    }

    pub(crate) fn into_parts(self) -> (AppServices, anyhow::Error) {
        (self.services, self.error)
    }
}

pub(crate) struct RetainedAppServicesConstructionError {
    error: anyhow::Error,
    cleanup_error: Option<anyhow::Error>,
    authority: Option<Arc<StartupCleanupAuthority>>,
}

impl RetainedAppServicesConstructionError {
    fn verified(error: anyhow::Error) -> Self {
        Self {
            error,
            cleanup_error: None,
            authority: None,
        }
    }

    fn new(
        error: anyhow::Error,
        cleanup_error: anyhow::Error,
        authority: Arc<StartupCleanupAuthority>,
    ) -> Self {
        Self {
            error,
            cleanup_error: Some(cleanup_error),
            authority: Some(authority),
        }
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        anyhow::Error,
        Option<anyhow::Error>,
        Option<Arc<StartupCleanupAuthority>>,
    ) {
        (self.error, self.cleanup_error, self.authority)
    }
}

impl std::fmt::Debug for RetainedAppServicesConstructionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RetainedAppServicesConstructionError")
            .field("error", &self.error)
            .field("cleanup_error", &self.cleanup_error)
            .field(
                "authority",
                &self.authority.as_ref().map(|_| "<retained>"),
            )
            .finish()
    }
}

impl std::fmt::Display for RetainedAppServicesConstructionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:#}{}",
            self.error,
            self.cleanup_error
                .as_ref()
                .map(|error| format!("; managed browser platform cleanup remains unverified: {error:#}"))
                .unwrap_or_default()
        )
    }
}

impl std::error::Error for RetainedAppServicesConstructionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// Startup-only cleanup authority used while `AppServices` is still being
/// composed.
///
/// `from_config_inner` starts loopback ingress servers before all of the
/// remaining fallible composition work has completed.  The ordinary Rust
/// drop path is not a proof that those ingresses have stopped, so the
/// database must stay open until the shared Browser/Gateway barrier confirms
/// quiescence.  This small authority is deliberately independent of
/// `AppServices`: it can outlive a failed composition and retain the exact
/// ingress/Hub handles needed for a later retry.
pub(crate) struct StartupCleanupAuthority {
    database: Database,
    browser_platform_shutdown: tokio::sync::Mutex<Option<BrowserPlatformShutdown>>,
    retry_worker_started: AtomicBool,
}

impl StartupCleanupAuthority {
    fn new(database: Database) -> Self {
        Self {
            database,
            browser_platform_shutdown: tokio::sync::Mutex::new(None),
            retry_worker_started: AtomicBool::new(false),
        }
    }

    async fn install_browser_platform(&self, shutdown: BrowserPlatformShutdown) {
        *self.browser_platform_shutdown.lock().await = Some(shutdown);
    }

    async fn browser_platform_shutdown(&self) -> Option<BrowserPlatformShutdown> {
        self.browser_platform_shutdown.lock().await.clone()
    }

    /// Close the managed ingress first and the database second.
    ///
    /// A failed ingress shutdown intentionally leaves the database open.  The
    /// caller retains this authority and can invoke the same method again;
    /// `BrowserPlatformShutdown` provides the single-flight/idempotent retry
    /// semantics for the actual Gateway, Browser MCP, and Hub owners.
    pub(crate) async fn cleanup(&self) -> anyhow::Result<()> {
        let browser_cleanup = match self.browser_platform_shutdown().await {
            Some(shutdown) => shutdown.shutdown().await,
            None => Ok(()),
        };
        close_database_after_browser_platform_cleanup(browser_cleanup, || self.database.close())
            .await
    }

    fn retain_retry_worker(self: &Arc<Self>) {
        if self
            .retry_worker_started
            .swap(true, Ordering::AcqRel)
        {
            return;
        }

        let authority = Arc::clone(self);
        tokio::spawn(async move {
            let mut delay = Duration::from_millis(250);
            loop {
                tokio::time::sleep(delay).await;
                match authority.cleanup().await {
                    Ok(()) => {
                        tracing::info!(
                            "retained startup cleanup authority completed after retry"
                        );
                        break;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "retained startup cleanup authority is still pending; retrying"
                        );
                        delay = (delay * 2).min(Duration::from_secs(5));
                    }
                }
            }
        });
    }
}

async fn finish_startup_cleanup_typed(
    authority: Arc<StartupCleanupAuthority>,
    error: anyhow::Error,
) -> Result<anyhow::Error, RetainedAppServicesConstructionError> {
    match authority.cleanup().await {
        Ok(()) => Ok(error),
        Err(cleanup_error) => Err(RetainedAppServicesConstructionError::new(
            error,
            cleanup_error,
            authority,
        )),
    }
}

async fn finish_startup_cleanup(
    authority: Arc<StartupCleanupAuthority>,
    error: anyhow::Error,
) -> anyhow::Error {
    match finish_startup_cleanup_typed(authority, error).await {
        Ok(error) => error,
        Err(retained) => {
            let (error, cleanup_error, authority) = retained.into_parts();
            // Compatibility callers may immediately drop the returned anyhow
            // error. Retain the exact ingress/Hub handles and open database in
            // a detached retry worker as well as in the downcastable error.
            match (cleanup_error, authority) {
                (Some(cleanup_error), Some(authority)) => {
                    authority.retain_retry_worker();
                    anyhow::Error::new(RetainedStartupCleanupError::new(
                        error,
                        cleanup_error,
                        authority,
                    ))
                }
                _ => anyhow::anyhow!(
                    "{error:#}; startup cleanup state was internally inconsistent"
                ),
            }
        }
    }
}

/// Error returned by `from_config` when startup cleanup could not yet be
/// verified.
///
/// The authority is retained both in this error (for a host that wants to
/// supervise retries) and by a bounded background retry worker.  This keeps
/// old callers safe even if they immediately propagate and drop the error:
/// neither the managed ingress handles nor the database are abandoned before
/// cleanup succeeds.
pub(crate) struct RetainedStartupCleanupError {
    error: anyhow::Error,
    cleanup_error: anyhow::Error,
    /// Held only for RAII retention: keeps the cleanup authority (and the
    /// resources it guards) alive while this error propagates.
    _authority: Arc<StartupCleanupAuthority>,
}

impl RetainedStartupCleanupError {
    fn new(
        error: anyhow::Error,
        cleanup_error: anyhow::Error,
        authority: Arc<StartupCleanupAuthority>,
    ) -> Self {
        Self {
            error,
            cleanup_error,
            _authority: authority,
        }
    }
}

impl std::fmt::Debug for RetainedStartupCleanupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RetainedStartupCleanupError")
            .field("error", &self.error)
            .field("cleanup_error", &self.cleanup_error)
            .field("authority", &"<retained>")
            .finish()
    }
}

impl std::fmt::Display for RetainedStartupCleanupError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:#}; managed browser platform cleanup remains unverified: {:#}",
            self.error, self.cleanup_error
        )
    }
}

impl std::error::Error for RetainedStartupCleanupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// Environment override for the host's `[tools]` policy.
///
/// The value is a JSON object with the same shape as the config table (the
/// `NomiToolPolicy` serde), e.g. `{"web":true,"domains":{"cron":false}}`; `{}`
/// asks for the permissive default (every family on).
///
/// It **replaces** the file's `[tools]` table wholesale instead of merging.
/// Merging can only ever narrow — every policy layer is subtractive — so it
/// could never switch a family the template turned off back on, which is exactly
/// what a caller spawning its own host wants (the SDK's `launchHarness` passes it
/// through `SpawnOptions.env`). A *partial* merge would also reset every key the
/// caller did not name; replacement keeps a spawned host deterministic — it gets
/// the toolset it asked for, not whatever the developer's
/// `~/.agent-store/config.toml` happens to say.
///
/// Gated by the same `adopt` flag as the file, so the desktop and web hosts
/// cannot be narrowed through the environment either.
const TOOLS_ENV: &str = "AGENT_STORE_TOOLS";

/// Environment override for the connector call policy (`[connector_proxy]`).
///
/// Same shape and same whole-replacement rule as [`TOOLS_ENV`] / `[tools]`, and
/// gated by the same adopt flag so the desktop and web hosts cannot be given a
/// call proxy through the environment either.
const CONNECTOR_PROXY_ENV: &str = "AGENT_STORE_CONNECTOR_PROXY";

/// Environment override for the expert export gate (`[expert_export]`, doc `32`
/// §6.2).
///
/// Same shape and same whole-replacement rule as [`TOOLS_ENV`] / `[tools]`, and
/// gated by the same adopt flag so the desktop and web hosts cannot be
/// *narrowed* through the environment either.
const EXPERT_EXPORT_ENV: &str = "AGENT_STORE_EXPERT_EXPORT";

/// Resolve this host's connector call policy (doc `24` §5.1, doc `26`).
///
/// Two deliberate properties, both load-bearing:
///
/// - **Opt-in, not file-presence-driven.** Gated on the same `adopt` flag as
///   `[tools]` (`--adopt-store-tool-policy`, set only by `apps/agent-store`), so
///   the desktop and web hosts — which read the same file for providers and
///   marketplaces — never expose a call proxy because of it.
/// - **Fail-closed about the decision to grant.** A missing file, a missing
///   table or an unparseable override all yield
///   [`ConnectorProxyPolicy::deny_all`]. The tool policy fails *open* because it
///   only ever subtracts from a surface the host already had; this one grants a
///   third party the ability to execute tools on the host's connections, so a
///   typo must never be the difference between "the proxy is off" and "the proxy
///   is on". (What the *contents* of an enabled table allow is a separate
///   question, answered by `allow`/`deny` — doc `26` §4.)
///
/// Kept pure so the rule above is testable without booting a database.
fn resolve_connector_proxy_policy(
    adopt: bool,
    path: Option<&std::path::Path>,
    env: Option<&str>,
) -> nomifun_app_server::agent_store::ConnectorProxyPolicy {
    use nomifun_app_server::agent_store::{AgentStoreConfig, AgentStoreConnectorProxy, ConnectorProxyPolicy};

    if !adopt {
        return ConnectorProxyPolicy::deny_all();
    }
    if let Some(raw) = env.map(str::trim).filter(|raw| !raw.is_empty()) {
        match serde_json::from_str::<AgentStoreConnectorProxy>(raw) {
            Ok(declared) => {
                tracing::info!(
                    target: "agent_store_connector_proxy",
                    "connector call policy taken from {CONNECTOR_PROXY_ENV}; the config file's [connector_proxy] table is ignored"
                );
                return ConnectorProxyPolicy::from_declared(&declared);
            }
            // Still fail closed: an unusable override does not fall back to a
            // possibly-wider file, because "the operator's intent is unclear" is
            // not a reason to grant execution.
            Err(error) => tracing::warn!(
                target: "agent_store_connector_proxy",
                "{CONNECTOR_PROXY_ENV} is not a valid connector proxy policy ({error}); the call proxy stays off"
            ),
        }
        return ConnectorProxyPolicy::deny_all();
    }
    path.and_then(AgentStoreConfig::load_ok)
        .map(|stored| stored.connector_proxy_policy())
        .unwrap_or_else(ConnectorProxyPolicy::deny_all)
}

/// Resolve whether this host's built-in file-based memory system is enabled,
/// from the agent-store config file's `[memory] enabled`.
///
/// Same two properties as [`resolve_host_tool_policy`], for the same reasons:
///
/// - **Opt-in, not file-presence-driven.** The desktop and web hosts point at
///   the same `~/.agent-store/config.toml` for providers and marketplaces, so
///   letting its `[memory]` table govern *their* sessions would silently change
///   behaviour on a host whose operator never intended it. Only
///   `apps/agent-store` adopts it (`--adopt-store-tool-policy`, the same flag
///   that already means "this host owns this file's host-policy tables").
/// - **Fail-open to enabled.** A missing or unparseable file, or no `[memory]`
///   table, keeps the upstream default (ON) — a typo must not silently strip a
///   host's memory.
///
/// Kept pure so the rule is testable without booting a database.
fn resolve_host_memory_enabled(adopt: bool, path: Option<&std::path::Path>) -> bool {
    if !adopt {
        return true;
    }
    path.and_then(nomifun_app_server::agent_store::AgentStoreConfig::load_ok)
        .map(|stored| stored.memory_enabled())
        .unwrap_or(true)
}

/// Resolve this host's global tool policy from the agent-store config file.
///
/// Two deliberate properties, both load-bearing:
///
/// - **Opt-in, not file-presence-driven.** `adopt` is a host decision
///   (`--adopt-store-tool-policy`, set only by `apps/agent-store`), so the
///   desktop and web hosts — which read the same file for providers and
///   marketplaces — never let it narrow their sessions.
/// - **Fail-open to the permissive default.** A missing or unparseable file, or
///   no `[tools]` table, yields [`NomiToolPolicy::default`], which constrains
///   nothing. A broken hand-edit must not be able to strip a host's tool surface.
///
/// `env` is the value of [`TOOLS_ENV`], passed in rather than read here so the
/// rule stays testable without mutating the process environment.
///
/// Kept pure so the rule above is testable without booting a database.
fn resolve_host_tool_policy(
    adopt: bool,
    path: Option<&std::path::Path>,
    env: Option<&str>,
) -> nomifun_api_types::NomiToolPolicy {
    if !adopt {
        return nomifun_api_types::NomiToolPolicy::default();
    }
    // An empty value means "unset", not "deny everything": the permissive
    // default is spelled `{}`, which is what serde makes of it anyway.
    if let Some(raw) = env.map(str::trim).filter(|raw| !raw.is_empty()) {
        match serde_json::from_str::<nomifun_api_types::NomiToolPolicy>(raw) {
            Ok(policy) => {
                tracing::info!(
                    target: "agent_store_tools",
                    "host tool policy taken from {TOOLS_ENV}; the config file's [tools] table is ignored"
                );
                return policy;
            }
            // Fail open to the file, exactly like an unusable file fails open to
            // the default: the operator's own declared policy beats silently
            // narrowing the surface because of a typo.
            Err(error) => tracing::warn!(
                target: "agent_store_tools",
                "{TOOLS_ENV} is not a valid tool policy ({error}); falling back to the config file"
            ),
        }
    }
    path.and_then(nomifun_app_server::agent_store::AgentStoreConfig::load_ok)
        .map(|stored| stored.tool_policy())
        .unwrap_or_default()
}

/// Resolve this host's expert export gate (doc `32` §6.2).
///
/// Deliberately the **`[tools]` shape, not the `[connector_proxy]` shape**:
/// `[expert_export]` only ever subtracts, so every failure arm lands on the
/// permissive default rather than on deny-all.
///
/// - **A non-adopting host gets the default, not `deny_all`.** The desktop and
///   web hosts point at the same config file for providers and marketplaces;
///   letting its `[expert_export]` table govern *their* export face would be a
///   silent policy change neither host asked for. Their default is "nothing
///   subtracted", which is what the table means when absent.
/// - **An unusable `AGENT_STORE_EXPERT_EXPORT` falls back to the file**, exactly
///   like [`TOOLS_ENV`]: the operator's own declared table beats silently
///   ignoring their intent over a typo. (Contrast
///   [`resolve_connector_proxy_policy`], where the same failure stays deny-all
///   because that table *grants* execution.)
///
/// Kept pure so the rule above is testable without booting a database.
fn resolve_expert_export_policy(
    adopt: bool,
    path: Option<&std::path::Path>,
    env: Option<&str>,
) -> nomifun_app_server::agent_store::ExpertExportPolicy {
    use nomifun_app_server::agent_store::{AgentStoreConfig, AgentStoreExpertExport, ExpertExportPolicy};

    if !adopt {
        return ExpertExportPolicy::allow_all();
    }
    if let Some(raw) = env.map(str::trim).filter(|raw| !raw.is_empty()) {
        match serde_json::from_str::<AgentStoreExpertExport>(raw) {
            Ok(declared) => {
                tracing::info!(
                    target: "agent_store_expert_export",
                    "expert export policy taken from {EXPERT_EXPORT_ENV}; the config file's [expert_export] table is ignored"
                );
                return ExpertExportPolicy::from_declared(&declared);
            }
            Err(error) => tracing::warn!(
                target: "agent_store_expert_export",
                "{EXPERT_EXPORT_ENV} is not a valid expert export policy ({error}); falling back to the config file"
            ),
        }
    }
    path.and_then(AgentStoreConfig::load_ok)
        .map(|stored| stored.expert_export_policy())
        .unwrap_or_else(ExpertExportPolicy::allow_all)
}

/// Resolve this host's MCP server declarations from `mcp.json`.
///
/// The declaration file is the **sibling** of the resolved agent-store config
/// file, so a host pointed at a custom `config.toml` gets a matching `mcp.json`
/// and tests can inject both at once. Same two load-bearing properties as the
/// tool policy above, with one addition:
///
/// - **Opt-in, not file-presence-driven** (`--adopt-store-mcp-declarations`, set
///   only by `apps/agent-store`);
/// - **fail-open to *nothing declared*.** A missing or unparseable file, or a
///   rejected entry, yields fewer servers — never a widened tool surface, and
///   never a change to any existing behaviour. The reasons are returned so the
///   host can report them once at startup instead of on every session build.
///
/// Kept pure so the rule above is testable without booting a database.
fn resolve_host_mcp_declarations(
    adopt: bool,
    config_path: Option<&std::path::Path>,
) -> (nomifun_api_types::NomiMcpDeclarations, Vec<String>) {
    if !adopt {
        return (nomifun_api_types::NomiMcpDeclarations::default(), Vec::new());
    }
    let Some(path) = config_path.map(declaration_file_for_config) else {
        return (nomifun_api_types::NomiMcpDeclarations::default(), Vec::new());
    };
    let mut warnings = Vec::new();
    if !path.is_file() {
        // Absent is the normal state for a host that never declared a server.
        return (nomifun_api_types::NomiMcpDeclarations::default(), warnings);
    }
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            warnings.push(format!(
                "{} is unreadable ({error}); declaring no MCP servers",
                path.display()
            ));
            return (nomifun_api_types::NomiMcpDeclarations::default(), warnings);
        }
    };
    match nomifun_api_types::NomiMcpDeclarations::parse(&source) {
        Ok(mut declarations) => {
            // A declared `cwd` is relative to **this file**, not to whatever
            // directory the host happened to be started from: the same
            // declaration must not mean two directories on two launches. The
            // engine therefore only ever receives an absolute path.
            declarations.resolve_cwd_relative_to(
                &path.parent().map(std::path::Path::to_path_buf).unwrap_or_default(),
            );
            for rejection in &declarations.rejected {
                warnings.push(format!(
                    "{}: mcpServers.{} was refused: {}",
                    path.display(),
                    rejection.name,
                    rejection.reason
                ));
            }
            (declarations, warnings)
        }
        Err(error) => {
            warnings.push(format!(
                "{} could not be parsed ({error}); declaring no MCP servers",
                path.display()
            ));
            (nomifun_api_types::NomiMcpDeclarations::default(), warnings)
        }
    }
}

/// `mcp.json` lives next to the resolved `config.toml` (`~/.agent-store/mcp.json`
/// by convention). The file with no parent (`config.toml` relative) resolves to
/// a relative `mcp.json`, which is still the sibling a caller would expect.
fn declaration_file_for_config(config_path: &std::path::Path) -> std::path::PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""))
        .join("mcp.json")
}

impl AppServices {
    /// Attach a host-level system toast notifier (desktop Tauri, future web, …).
    /// Safe to call after boot; no-ops replace any previous attachment.
    pub fn attach_system_task_notifier(
        &self,
        notifier: Arc<dyn nomifun_notify::SystemTaskNotifier>,
    ) {
        self.system_notifier_slot.attach(notifier);
    }

    /// Bind the process server-lock authority to these exact services.
    ///
    /// Both the configured data directory and SQLite's live `main` database
    /// are compared by OS file identity before the authority is retained. This
    /// prevents a lock for directory A from authorizing the boot classification
    /// sweep in a database opened from directory B, without rejecting valid
    /// path aliases. The authority is not process-tree termination proof.
    pub async fn with_boot_reconciliation_authority(
        self,
        authority: crate::bootstrap::BootServerLockAuthority,
        config: &AppConfig,
    ) -> anyhow::Result<Self> {
        match self
            .try_with_boot_reconciliation_authority(authority, config)
            .await
        {
            Ok(services) => Ok(services),
            Err(failure) => {
                let (services, error) = failure.into_parts();
                Err(services.cleanup_after_startup_failure(error).await)
            }
        }
    }

    /// Desktop startup needs to retain the exact services that still own
    /// browser/Gateway cleanup when this late boot stage fails. Other entry
    /// points use [`Self::with_boot_reconciliation_authority`], which preserves
    /// the historical "cleanup before returning" behavior.
    pub(crate) async fn try_with_boot_reconciliation_authority(
        mut self,
        authority: crate::bootstrap::BootServerLockAuthority,
        config: &AppConfig,
    ) -> Result<Self, RetainedAppServicesStartupError> {
        let config_dir_protected = match authority.protects_data_dir(&config.data_dir) {
            Ok(value) => value,
            Err(error) => {
                return Err(RetainedAppServicesStartupError::new(self, error));
            }
        };
        let services_dir_protected = match authority.protects_data_dir(&self.data_dir) {
            Ok(value) => value,
            Err(error) => {
                return Err(RetainedAppServicesStartupError::new(self, error));
            }
        };
        if !config_dir_protected || !services_dir_protected {
            let data_dir = self.data_dir.display().to_string();
            return Err(RetainedAppServicesStartupError::new(
                self,
                anyhow::anyhow!(
                    "boot reconciliation authority does not protect AppServices data directory {}",
                    data_dir
                ),
            ));
        }

        let database_protected = match authority
            .protects_database(&self.database, &config.database_path())
            .await
        {
            Ok(value) => value,
            Err(error) => {
                return Err(RetainedAppServicesStartupError::new(self, error));
            }
        };
        if !database_protected {
            return Err(RetainedAppServicesStartupError::new(
                self,
                anyhow::anyhow!(
                    "boot reconciliation authority/database mismatch for data directory {}",
                    config.data_dir.display()
                ),
            ));
        }

        self._boot_reconciliation_authority = Some(authority);
        // Requirement attachments have no delete journal in a profile without
        // the Requirements runtime.
        #[cfg(feature = "runtime")]
        if let Err(error) = self.requirement_service.recover_pending_attachment_deletes().await {
            return Err(RetainedAppServicesStartupError::new(
                self,
                anyhow::anyhow!(
                    "attachment delete-journal boot reconciliation failed: {error}"
                ),
            ));
        }
        Ok(self)
    }

    pub(crate) async fn has_valid_boot_reconciliation_authority(
        &self,
    ) -> anyhow::Result<bool> {
        let Some(authority) = self._boot_reconciliation_authority.as_ref() else {
            return Ok(false);
        };
        Ok(authority.protects_data_dir(&self.data_dir)?
            && authority
                .protects_database(
                    &self.database,
                    &nomifun_common::storage_paths::resolve_database_path(&self.data_dir),
                )
                .await?)
    }

    /// Replace the process-local Agent runtime registry after construction.
    ///
    /// Primarily used by tests to inject mock implementations.
    pub fn with_agent_runtime_registry(mut self, runtime_registry: Arc<dyn AgentRuntimeRegistry>) -> Self {
        self.agent_runtime_registry = runtime_registry;
        self
    }

    /// Explicitly stop Gateway plus the optional managed Browser platform.
    /// Teardown is asynchronous and must be confirmed before an entry point
    /// closes the database or reports startup/shutdown success; relying on
    /// `Drop` is insufficient even when `browser-use` is disabled.
    pub async fn shutdown_browser_platform(&self) -> anyhow::Result<()> {
        self.browser_platform_shutdown.shutdown().await
    }

    /// Gracefully stop the process-wide Managed Search handle when present.
    /// Conversation runtime teardown must not call this; only Host shutdown
    /// owns the process-level Search lifecycle.
    #[cfg(feature = "managed-search")]
    pub(crate) async fn shutdown_managed_search(&self) -> anyhow::Result<()> {
        if let Some(managed_web) = self.managed_web.as_ref() {
            managed_web
                .shutdown()
                .await
                .map_err(|error| anyhow::anyhow!("managed search shutdown failed: {error}"))?;
        }
        Ok(())
    }

    /// Close browser resources and the database after a startup-stage failure,
    /// preserving the original failure as the primary error.
    pub async fn cleanup_after_startup_failure(&self, error: anyhow::Error) -> anyhow::Error {
        let authority = Arc::new(StartupCleanupAuthority::new(self.database.clone()));
        authority
            .install_browser_platform(self.browser_platform_shutdown.clone())
            .await;
        finish_startup_cleanup(authority, error).await
    }

    /// Inject the one main-process browser authority.
    ///
    /// Kept as a builder so the native host can compose the Chromium adapter
    /// after resolving its bundled executable and encrypted identity vault.
    #[cfg(feature = "browser-use")]
    pub(crate) async fn with_browser_session_hub(
        mut self,
        hub: Arc<nomifun_browser_platform::BrowserSessionHub>,
    ) -> anyhow::Result<Self> {
        use tokio::time::Duration;

        let shutdown_coordinator = BrowserShutdownCoordinator::new(Arc::clone(&hub));
        self.browser_platform_shutdown
            .set_hub_coordinator(shutdown_coordinator)
            .await;
        if let Err(error) = self._browser_lane_provider_slot.install(Arc::new(
            crate::browser_lane_provider::HubBrowserLaneClientProvider::new(
                Arc::clone(&hub),
                Arc::clone(&self.execution_conversation_boundary),
                Duration::from_secs(60),
                Arc::clone(&self.authoritative_user_id),
            ),
        )) {
            let cleanup_error = self.browser_platform_shutdown.shutdown().await.err();
            if cleanup_error.is_none() {
                self.database.close().await;
            }
            let error = anyhow::Error::new(error);
            return Err(match cleanup_error {
                Some(cleanup_error) => anyhow::anyhow!(
                    "{error:#}; managed browser platform cleanup after composition failure also failed: {cleanup_error:#}"
                ),
                None => error,
            });
        }

        if let Some(server) = &self._browser_mcp_server {
            server.set_hub(Arc::downgrade(&hub));
        }

        let sweep_hub = Arc::clone(&hub);
        let sweep = tokio::spawn(async move {
            loop {
                // Read the live policy for every cycle. Resource-policy
                // updates may change the lifecycle cadence, and a fixed
                // application-level interval would silently ignore that
                // setting until restart.
                let sweep_period_ms = sweep_hub
                    .resource_policy()
                    .await
                    .lifecycle_sweep_period_ms
                    .max(1);
                // The first sleep intentionally avoids an eager startup sweep
                // before runtimes have finished attaching their owner leases.
                tokio::time::sleep(Duration::from_millis(sweep_period_ms)).await;
                if let Err(error) = sweep_hub.sweep().await {
                    tracing::warn!(
                        code = ?error.code,
                        retryable = error.retryable,
                        "browser lifecycle sweep failed"
                    );
                }
            }
        });

        let events_rx = hub.subscribe();
        let event_bus = self.event_bus.clone();
        let ws_manager = self.ws_manager.clone();
        let installation_owner = self.authoritative_user_id.clone();
        let events = tokio::spawn(forward_browser_inventory_events(
            events_rx,
            event_bus,
            ws_manager,
            installation_owner,
        ));

        let telemetry_hub = Arc::clone(&hub);
        let telemetry = tokio::spawn(async move {
            let mut system = sysinfo::System::new();
            // CPU usage is delta-based. This first refresh establishes the
            // baseline; the immediate startup sample deliberately leaves CPU
            // pressure unknown while still publishing memory and process RSS.
            system.refresh_cpu_usage();
            let root_pids = telemetry_hub.managed_host_process_ids().await;
            let initial_sample = sample_browser_resources(&mut system, &root_pids, None);
            telemetry_hub
                .update_resource_telemetry(initial_sample)
                .await;
            loop {
                let sample_period_ms = telemetry_hub.resource_policy().await.sample_period_ms;
                // Honor the policy period while preserving sysinfo's minimum
                // delta window for an accurate CPU sample.
                tokio::time::sleep(
                    Duration::from_millis(sample_period_ms.max(1))
                        .max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL),
                )
                .await;
                system.refresh_cpu_usage();
                let root_pids = telemetry_hub.managed_host_process_ids().await;
                let cpu_usage_percent = system.global_cpu_usage();
                let sample = sample_browser_resources(
                    &mut system,
                    &root_pids,
                    Some(cpu_usage_percent),
                );
                telemetry_hub.update_resource_telemetry(sample).await;
            }
        });

        self._browser_platform_tasks = Some(BrowserPlatformTasks {
            sweep,
            events,
            telemetry,
        });
        self.browser_session_hub = Some(hub);
        Ok(self)
    }

    /// Wire the dependency bundle into the Platform Gateway MCP server.
    /// Called from `create_router` after `build_module_states` (the
    /// `ConversationService` / `CronService` instances live there).
    #[cfg(feature = "gateway")]
    pub(crate) async fn inject_gateway_deps(&self, deps: Arc<nomifun_gateway::GatewayDeps>) {
        if let Some(server) = &self._gateway_mcp_server {
            server.set_deps(deps).await;
        }
    }

    pub async fn from_config(database: Database, config: &AppConfig) -> anyhow::Result<Self> {
        Self::from_config_with_capabilities(database, config, AppHostCapabilities::default()).await
    }

    pub async fn from_config_with_capabilities(
        database: Database,
        config: &AppConfig,
        capabilities: AppHostCapabilities,
    ) -> anyhow::Result<Self> {
        match Self::try_from_config_with_capabilities(database, config, capabilities).await {
            Ok(services) => Ok(services),
            Err(failure) => {
                let (error, cleanup_error, authority) = failure.into_parts();
                match (cleanup_error, authority) {
                    (None, None) => Err(error),
                    (Some(cleanup_error), Some(authority)) => {
                        authority.retain_retry_worker();
                        Err(anyhow::Error::new(RetainedStartupCleanupError::new(
                            error,
                            cleanup_error,
                            authority,
                        )))
                    }
                    _ => Err(anyhow::anyhow!(
                        "{error:#}; startup cleanup state was internally inconsistent"
                    )),
                }
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) async fn try_from_config(
        database: Database,
        config: &AppConfig,
    ) -> Result<Self, RetainedAppServicesConstructionError> {
        Self::try_from_config_with_capabilities(database, config, AppHostCapabilities::default())
            .await
    }

    pub(crate) async fn try_from_config_with_capabilities(
        database: Database,
        config: &AppConfig,
        capabilities: AppHostCapabilities,
    ) -> Result<Self, RetainedAppServicesConstructionError> {
        let startup_cleanup_authority =
            Arc::new(StartupCleanupAuthority::new(database.clone()));
        match Self::from_config_inner(
            database,
            config,
            capabilities,
            Arc::clone(&startup_cleanup_authority),
        )
        .await
        {
            Ok(services) => Ok(services),
            Err(error) => match finish_startup_cleanup_typed(startup_cleanup_authority, error).await {
                Ok(error) => Err(RetainedAppServicesConstructionError::verified(error)),
                Err(retained) => Err(retained),
            },
        }
    }

    async fn from_config_inner(
        database: Database,
        config: &AppConfig,
        capabilities: AppHostCapabilities,
        startup_cleanup_authority: Arc<StartupCleanupAuthority>,
    ) -> anyhow::Result<Self> {
        let boot = Instant::now();
        #[cfg(not(feature = "managed-search"))]
        let _ = capabilities;
        // Brand computer-use permission-error guidance with the host app's name so
        // failures say "grant Flowy … then quit and reopen Flowy" instead of a
        // generic "this app" — which a model otherwise misreads as the terminal /
        // editor and sends the user to grant the wrong process. Set once, here, so
        // every later `observe` / screenshot / input failure carries the right name.
        #[cfg(feature = "computer-use")]
        nomi_computer::set_host_app_label("Flowy");

        let data_dir = config.data_dir.clone();
        let work_dir = config.work_dir.clone();
        let work_dir_is_cli_override = config.work_dir_is_cli_override;
        // The on-device model feature has been retired. Rename any leftover tree
        // out of the hot path immediately, then delete in the background so a
        // multi-gigabyte recursive remove cannot block socket readiness.
        let retired_model_dir = data_dir.join("local-ai");
        match std::fs::symlink_metadata(&retired_model_dir) {
            Ok(meta) if meta.is_dir() => {
                let trash = data_dir.join(format!(
                    "local-ai.trash-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                ));
                match std::fs::rename(&retired_model_dir, &trash) {
                    Ok(()) => {
                        tokio::task::spawn_blocking(move || {
                            if let Err(error) = std::fs::remove_dir_all(&trash) {
                                tracing::warn!(
                                    path = %trash.display(),
                                    %error,
                                    "Could not remove retired on-device model data"
                                );
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(
                            path = %retired_model_dir.display(),
                            %error,
                            "Could not retire on-device model data off the startup path; falling back to blocking remove"
                        );
                        if let Err(error) = std::fs::remove_dir_all(&retired_model_dir)
                            && error.kind() != std::io::ErrorKind::NotFound
                        {
                            tracing::warn!(
                                path = %retired_model_dir.display(),
                                %error,
                                "Could not remove retired on-device model data"
                            );
                        }
                    }
                }
            }
            Ok(_) => {
                if let Err(error) = std::fs::remove_file(&retired_model_dir)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(
                        path = %retired_model_dir.display(),
                        %error,
                        "Could not remove retired on-device model path"
                    );
                }
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(
                    path = %retired_model_dir.display(),
                    %error,
                    "Could not inspect retired on-device model data"
                );
            }
            Err(_) => {}
        }
        tracing::info!(
            elapsed_ms = boot.elapsed().as_millis(),
            "startup: AppServices retired-model cleanup done"
        );
        nomi_config::register_dep_gate_hooks();
        let mut warmup = vec![nomi_config::RuntimeDep::Ripgrep];
        if cfg!(windows) {
            warmup.push(nomi_config::RuntimeDep::Pwsh);
        }
        nomi_config::spawn_background_install(warmup);
        // Security hard-cut: older builds persisted live loopback root tokens in
        // this beacon. Scoped child capabilities make discovery without an
        // authoritative session impossible, so remove both the final and
        // interrupted-write files before any new loopback issuer starts.
        for obsolete in ["mcp-endpoints.json", "mcp-endpoints.json.tmp"] {
            let path = data_dir.join(obsolete);
            if let Err(error) = std::fs::remove_file(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %path.display(), %error, "Could not remove obsolete MCP secret beacon");
            }
        }
        // Terminal MCP launch files are ephemeral. Older versions embedded a
        // process-wide token in these files; current versions keep even scoped
        // child credentials in the inherited process environment. Reset the
        // directory on every boot so neither historical nor stale session
        // configuration survives a backend restart.
        let terminal_mcp_dir = data_dir.join("terminal-mcp");
        match std::fs::symlink_metadata(&terminal_mcp_dir) {
            Ok(meta) if meta.is_dir() => {
                let trash = data_dir.join(format!(
                    "terminal-mcp.trash-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                ));
                match std::fs::rename(&terminal_mcp_dir, &trash) {
                    Ok(()) => {
                        tokio::task::spawn_blocking(move || {
                            if let Err(error) = std::fs::remove_dir_all(&trash) {
                                tracing::warn!(
                                    path = %trash.display(),
                                    %error,
                                    "Could not reset ephemeral terminal MCP config directory"
                                );
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(
                            path = %terminal_mcp_dir.display(),
                            %error,
                            "Could not retire terminal MCP config off the startup path; falling back to blocking remove"
                        );
                        if let Err(error) = std::fs::remove_dir_all(&terminal_mcp_dir)
                            && error.kind() != std::io::ErrorKind::NotFound
                        {
                            tracing::warn!(
                                path = %terminal_mcp_dir.display(),
                                %error,
                                "Could not reset ephemeral terminal MCP config directory"
                            );
                        }
                    }
                }
            }
            Ok(_) => {
                if let Err(error) = std::fs::remove_file(&terminal_mcp_dir)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(
                        path = %terminal_mcp_dir.display(),
                        %error,
                        "Could not reset ephemeral terminal MCP config path"
                    );
                }
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(
                    path = %terminal_mcp_dir.display(),
                    %error,
                    "Could not inspect ephemeral terminal MCP config directory"
                );
            }
            Err(_) => {}
        }
        let auth_policy = config.auth_policy;
        let local_trust_secret = config.local_trust_secret.clone();
        let app_version = config.app_version.clone();
        let user_repo: Arc<dyn IUserRepository> =
            Arc::new(SqliteUserRepository::new(database.pool().clone()));

        // Per-companion Remote front-door tokens: the repo persists each
        // companion's token hash; the validator caches `token -> companion_id`
        // in memory, hydrated from the DB at boot. An empty map means the front
        // door stays closed until a token is minted.
        let companion_token_repo: Arc<dyn ICompanionTokenRepository> =
            Arc::new(SqliteCompanionTokenRepository::new(database.pool().clone()));
        let initial_tokens = companion_token_repo.list_all().await.unwrap_or_else(|e| {
            tracing::warn!("failed to load companion access tokens at boot (Remote front door stays closed until a token is minted): {e}");
            Vec::new()
        });
        let companion_token_validator = Arc::new(CompanionTokenValidator::new(initial_tokens));

        // Resolve JWT secret: env var → installation-owner DB field → random generation
        let env_secret = std::env::var("JWT_SECRET").ok();
        let installation_owner = user_repo
            .get_system_user()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to get installation owner: {e}"))?
            .ok_or_else(|| {
                anyhow::anyhow!("Database invariant violated: installation owner is missing")
            })?;
        let authoritative_user_id: Arc<str> = Arc::from(installation_owner.user_id.as_str());

        let db_secret = installation_owner.jwt_secret.as_deref().filter(|s| !s.is_empty());

        let (secret, is_new) = resolve_jwt_secret(env_secret.as_deref(), db_secret);

        // Persist newly generated secret to database
        if is_new {
            user_repo
                .update_jwt_secret(installation_owner.user_id.as_str(), &secret)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to persist JWT secret: {e}"))?;
            tracing::info!("Generated and persisted new JWT secret");
        }

        let encryption_key = load_or_create_data_encryption_key(&data_dir, &secret)
            .map_err(|e| anyhow::anyhow!("Failed to load data encryption key: {e}"))?;

        let remote_agent_repo = Arc::new(SqliteRemoteAgentRepository::new(database.pool().clone()));
        let provider_repo = Arc::new(SqliteProviderRepository::new(database.pool().clone()));
        let provider_model_repo: Arc<dyn IProviderModelRepository> =
            Arc::new(SqliteProviderModelRepository::new(database.pool().clone()));
        // The free-model supply is an optional operator feature. When it is
        // disabled, do not even construct the loopback server or start the
        // refresh task: constructing the service would still allow its
        // OpenCode health/catalog paths to make upstream requests.
        let (managed_model_service, managed_model_server, managed_model_refresh_task) =
            if nomifun_common::free_models_enabled() {
                // Start the stable managed-model loopback supply and provision
                // its provider projection before model-profile reconciliation
                // or agent factory construction. A seed catalog makes a fresh
                // install usable without blocking boot on discovery.
                let (managed_model_service, managed_model_server) =
                    nomifun_system::start_and_provision_free_model_with_preferences(
                        provider_repo.clone(),
                        provider_model_repo.clone(),
                        Some(Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
                            database.pool().clone(),
                        ))),
                        encryption_key,
                    )
                    .await
                    .map_err(|e| anyhow::anyhow!("Failed to provision NomiFun free model service: {e}"))?;
                // Refresh immediately, then about every six hours with jitter.
                // Failed attempts retain the current catalog and use capped
                // exponential backoff. Successful refreshes atomically seed
                // profiles for newly discovered models.
                let managed_model_refresh_task = {
                    let profile_repo = provider_model_repo.clone();
                    nomifun_system::ManagedModelRefreshTask::start_with_success_hook(
                        managed_model_service.clone(),
                        move |status| {
                            let profile_repo = profile_repo.clone();
                            async move {
                                let Some(provider_id) = status.provider_id.as_deref() else {
                                    tracing::warn!("Managed free-model refresh returned no provider id");
                                    return;
                                };
                                let models = status
                                    .models
                                    .iter()
                                    .map(|model| model.id.as_str())
                                    .collect::<Vec<_>>();
                                match nomifun_system::seed_missing_inferred_profiles(
                                    profile_repo.as_ref(),
                                    provider_id,
                                    nomifun_system::FREE_MODEL_PLATFORM,
                                    &models,
                                )
                                .await
                                {
                                    Ok(seeded) if seeded > 0 => tracing::info!(
                                        seeded,
                                        "Managed free-model refresh seeded inferred model profiles"
                                    ),
                                    Ok(_) => {}
                                    Err(error) => tracing::warn!(
                                        error = %error,
                                        "Managed free-model profile reconciliation failed"
                                    ),
                                }
                            }
                        },
                    )
                };
                (
                    Some(managed_model_service),
                    Some(managed_model_server),
                    Some(managed_model_refresh_task),
                )
            } else {
                tracing::info!(
                    "Managed free models disabled by {0}; skipping loopback provisioning and refresh",
                    nomifun_common::FREE_MODELS_ENV
                );
                (None, None, None)
            };
        // User-configured MCP servers — injected into ACP `session/new`
        // so the agent gets the operator's tools (ELECTRON-1JG fix).
        let mcp_server_repo: Arc<dyn IMcpServerRepository> =
            Arc::new(SqliteMcpServerRepository::new(database.pool().clone()));
        // MCP OAuth service for remote (SSE/Streamable HTTP) servers: injects
        // the stored bearer token into transport headers at session build and
        // backs the runtime 401 → refresh → single-retry path.
        let mcp_oauth_service = nomifun_mcp::McpOAuthService::new_dynamic(
            Arc::new(SqliteOAuthTokenRepository::new(database.pool().clone()))
                as Arc<dyn IOAuthTokenRepository>,
        )
        .with_registration_repository(Arc::new(
            SqliteOAuthClientRegistrationRepository::new(database.pool().clone()),
        ) as Arc<dyn IOAuthClientRegistrationRepository>);

        let agent_metadata_repo: Arc<dyn IAgentMetadataRepository> =
            Arc::new(SqliteAgentMetadataRepository::new(database.pool().clone()));
        let agent_registry = AgentRegistry::new(agent_metadata_repo);
        agent_registry
            .hydrate()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to hydrate agent registry: {e}"))?;

        let acp_session_repo: Arc<dyn IAcpSessionRepository> =
            Arc::new(SqliteAcpSessionRepository::new(database.pool().clone()));
        let acp_agent_service = AcpSessionSyncService::new(acp_session_repo.clone());

        let conversation_repo: Arc<dyn IConversationRepository> =
            Arc::new(SqliteConversationRepository::new(database.pool().clone()));
        let execution_conversation_boundary: Arc<dyn ExecutionConversationBoundary> = Arc::new(
            RepositoryExecutionConversationBoundary::new(Arc::new(
                nomifun_db::SqliteAgentExecutionRepository::new(database.pool().clone()),
            )),
        );

        // Skill paths need app resource dir (for builtin rules) + data dir
        // (for user skills + materialized views). AcpSkillManager uses these
        // for first-message skill index/body loading.
        let app_resource_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok())
            .and_then(|p| p.parent().map(|pp| pp.to_path_buf()))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let skill_paths = Arc::new(nomifun_extension::resolve_skill_paths(
            &app_resource_dir,
            &data_dir,
        ));

        // Absolute path to this process's binary. Reused as the `command` for
        // stdio MCP bridges spawned by agent sessions.
        let backend_binary_path = Arc::new(
            std::env::current_exe()
                .map_err(|error| anyhow::anyhow!("failed to resolve backend executable path: {error}"))?,
        );
        let backend_binary_path_utf8 =
            require_utf8_executable_path(backend_binary_path.as_path())?;

        // Event bus is shared by every service that broadcasts WS events.
        // Constructed here (rather than inline in the returned struct) so the
        // requirement service + sink built below share the same bus.
        // 1024: shared by every domain incl. per-chunk terminal output; lag
        // now also emits sync.resync-required, but a larger buffer keeps
        // drops rare in the first place.
        let event_bus = Arc::new(BroadcastEventBus::new(1024));

        // Late-bound OS/system toast slot. Host-attached and independent of the
        // Requirements runtime, so it exists in every profile.
        let system_notifier_slot = Arc::new(nomifun_notify::SystemNotifierSlot::new());

        // Requirement service + sink. Built before the agent factory because the
        // factory needs the sink to register the nomi native requirement tools.
        // Runtime-only: the `store-core` profile hosts no Requirements runtime,
        // so the service, its MCP issuer and their sinks are all compiled out
        // (doc `53` §3.6).
        #[cfg(feature = "runtime")]
        let requirement_repo: Arc<dyn nomifun_db::IRequirementRepository> = Arc::new(
            nomifun_db::SqliteRequirementRepository::new(database.pool().clone()),
        );
        #[cfg(feature = "runtime")]
        let requirement_emitter = nomifun_requirement::RequirementEventEmitter::new(
            event_bus.clone(),
            authoritative_user_id.clone(),
        );
        // Completion notifier: on a requirement reaching a terminal state, notify
        // its tag's bound webhook AND (when a host attaches) the OS system toast.
        // Fan-out keeps RequirementService on a single fire point. Injected into
        // the SINGLETON so it fires on BOTH completion paths — the Agent
        // self-report sink AND the AutoWork runner's `finalize_if_needed` (both
        // clone from this instance, propagating the notifier field). The repos
        // share the same pool as `build_webhook_state`, so they read the same
        // `webhooks` / `tag_settings` tables.
        #[cfg(feature = "runtime")]
        let webhook_repo_for_notifier: Arc<dyn nomifun_db::IWebhookRepository> = Arc::new(
            nomifun_db::SqliteWebhookRepository::new(database.pool().clone()),
        );
        #[cfg(feature = "runtime")]
        let tag_setting_repo_for_notifier: Arc<dyn nomifun_db::ITagSettingRepository> = Arc::new(
            nomifun_db::SqliteTagSettingRepository::new(database.pool().clone()),
        );
        #[cfg(feature = "runtime")]
        let webhook_notifier = nomifun_webhook::CompletionNotifierImpl::new(
            tag_setting_repo_for_notifier,
            webhook_repo_for_notifier,
            Arc::new(nomifun_webhook::DefaultWebhookSender::new()),
        )
        .into_arc();
        #[cfg(feature = "runtime")]
        let settings_repo_for_notifier: Arc<dyn nomifun_db::ISettingsRepository> =
            Arc::new(SqliteSettingsRepository::new(database.pool().clone()));
        #[cfg(feature = "runtime")]
        let system_notifier = nomifun_notify::SystemCompletionNotifier::new(
            system_notifier_slot.clone(),
            settings_repo_for_notifier,
        )
        .into_arc();
        #[cfg(feature = "runtime")]
        let completion_notifier = nomifun_requirement::FanOutCompletionNotifier::new(vec![
            webhook_notifier,
            system_notifier,
        ])
        .into_arc();
        #[cfg(feature = "runtime")]
        let attachment_repo: Arc<dyn nomifun_db::IAttachmentRepository> = Arc::new(
            nomifun_db::SqliteAttachmentRepository::new(database.pool().clone()),
        );
        #[cfg(feature = "runtime")]
        let attachment_store = Arc::new(nomifun_requirement::AttachmentStore::new(
            data_dir.clone(),
            attachment_repo,
        ));
        #[cfg(feature = "runtime")]
        let requirement_service = Arc::new(
            nomifun_requirement::RequirementService::new(requirement_repo, requirement_emitter)
                .with_completion_notifier(completion_notifier)
                .with_attachment_store(attachment_store),
        );
        #[cfg(feature = "runtime")]
        let requirement_sink =
            nomifun_requirement::RequirementServiceSink::into_arc(requirement_service.clone());

        // Requirement MCP server: gives ACP AutoWork sessions the
        // `requirement_complete` / `requirement_update_status` declaration tools
        // over a stdio bridge (claude/codex/gemini are stdio-only for MCP).
        // Failure is non-fatal — ACP sessions then keep the tool-free contract
        // and `requirement_mcp_enabled` stays false. Wired to the SAME singleton
        // the sink/AutoWork runner use (held as a Weak).
        #[cfg(feature = "runtime")]
        let (requirement_mcp_server, requirement_mcp_config) =
            match nomifun_requirement::RequirementMcpServer::start().await {
                Ok(srv) => {
                    srv.set_service(Arc::downgrade(&requirement_service)).await;
                    let config = srv.issuer_config(backend_binary_path_utf8.clone());
                    tracing::info!(port = config.port(), "Requirement MCP server started");
                    (Some(srv), Some(config))
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Requirement MCP server failed to start; ACP AutoWork verdict tools disabled");
                    (None, None)
                }
            };

        // Platform Gateway MCP server: gives owner Agent sessions (Channel
        // Agent and companion conversations included) the `nomi_*` tools over
        // a stdio bridge. Started BEFORE the agent factory so the factory can
        // carry the connection config; the deps bundle is late-wired from
        // `create_router` (the conversation/cron services are built there).
        // Failure is non-fatal — flagged sessions then lack the desktop tools.
        #[cfg(feature = "gateway")]
        let (gateway_mcp_server, gateway_mcp_config) =
            match nomifun_gateway::GatewayMcpServer::start().await {
                Ok(srv) => {
                    let srv = Arc::new(srv);
                    let config = srv.issuer_config(
                        backend_binary_path_utf8.clone(),
                        authoritative_user_id.to_string(),
                    );
                    tracing::info!(port = config.port(), "Gateway MCP server started");
                    (Some(srv), Some(config))
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Gateway MCP server failed to start; platform tools disabled");
                    (None, None)
                }
            };
        // No gateway in this build (`store-core`): no issuer, no tools.
        #[cfg(not(feature = "gateway"))]
        let gateway_mcp_config: Option<GatewayMcpConfig> = None;
        // Register the first long-lived ingress immediately. Any later
        // composition failure must quiesce Gateway before the database closes;
        // waiting until the final AppServices struct exists leaves a large
        // unsafe window in which Drop is the only shutdown signal.
        #[cfg(feature = "gateway")]
        let browser_platform_shutdown =
            BrowserPlatformShutdown::gateway_only_early(gateway_mcp_server.clone());
        #[cfg(not(feature = "gateway"))]
        let browser_platform_shutdown = BrowserPlatformShutdown::default();
        startup_cleanup_authority
            .install_browser_platform(browser_platform_shutdown.clone())
            .await;

        // Reliable-launch (`open`) MCP config — Windows only. macOS/Linux already
        // launch URLs/apps reliably (`open`/`xdg-open`), so the agent needs no
        // nudging there; on Windows it stops the agent from using the fragile
        // `cmd /c start` (which mis-parses URLs as window titles and pops
        // "Windows cannot find '\\'" dialogs). Stateless — no server to start,
        // just the binary path so the assembler can spawn `mcp-open-stdio`.
        let open_mcp_config =
            cfg!(target_os = "windows").then(|| nomifun_api_types::OpenMcpConfig {
                binary_path: backend_binary_path_utf8.clone(),
            });

        // Computer-use discrete-tool MCP config — every desktop OS (macOS /
        // Windows / Linux), gated ONLY on the `computer-use` feature (else
        // `mcp-computer-stdio` is a stub, so we'd inject a bridge the binary
        // can't serve). Lets codex/ACP sessions drive the desktop (snapshot /
        // click / type / launch) via `nomicore mcp-computer-stdio`, mirroring the
        // in-process `ComputerTool` the nomi engine already gets on all platforms
        // (`nomi-a11y` implements macOS AX / Windows UIA / Linux AT-SPI backends).
        // Platform reality the bridge surfaces honestly: macOS needs the user to
        // grant TCC (Accessibility + Screen Recording) or ops error out; Linux
        // lacks OCR + cross-app window focus and degrades synthetic input on
        // Wayland. None of that warrants gating the bridge off — the tools simply
        // report `Unsupported` where the OS can't serve them.
        let computer_mcp_config =
            cfg!(feature = "computer-use").then(|| nomifun_api_types::ComputerMcpConfig {
                binary_path: backend_binary_path_utf8.clone(),
            });

        // Singleton knowledge service: knowledge base registry + workspace
        // mounting. Shared by the `/api/knowledge/*` routes and the
        // conversation service (mount-at-task-start).
        let knowledge_repo: Arc<dyn nomifun_db::IKnowledgeRepository> = Arc::new(
            nomifun_db::SqliteKnowledgeRepository::new(database.pool().clone()),
        );
        let knowledge_service = Arc::new(nomifun_knowledge::KnowledgeService::new(
            knowledge_repo,
            &data_dir,
            nomifun_knowledge::KnowledgeEventEmitter::new(
                event_bus.clone(),
                authoritative_user_id.clone(),
            ),
        ));
        // Late-wire the LLM seam for knowledge autogen / snapshot compression
        // (`LiveKnowledgeCompleter` resolves the first enabled provider/model
        // per call, so it tolerates providers configured after boot). NOTE:
        // `provider_repo` is moved into `build_agent_factory` below — clone.
        let knowledge_completer: Arc<dyn nomifun_knowledge::KnowledgeCompleter> =
            Arc::new(nomifun_ai_agent::LiveKnowledgeCompleter {
                provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
                provider_model_repo: provider_model_repo.clone(),
                encryption_key,
                workspace: data_dir.clone(),
            });
        knowledge_service.set_completer(knowledge_completer.clone());
        // The learning pipeline gets its OWN completer instance on its own
        // trait (`LearningCompleter`, with per-stage max_tokens budgets):
        // course generation / concept graphs / reflection grading must not
        // share the knowledge autogen instance, whose 8192-token cap is
        // tuned for README overviews and cannot be overridden per call.
        let live_learning_completer = Arc::new(nomifun_ai_agent::LiveLearningCompleter {
            provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
            provider_model_repo: provider_model_repo.clone(),
            encryption_key,
            workspace: data_dir.clone(),
        });
        // 两个档案开关共用的挂载体：mount 失败只降级留痕，绝不阻断启动
        // （观测面纪律同 smoke）。
        let mount_archive = |completer: Arc<dyn nomifun_learning::LearningCompleter>,
                             dir: std::path::PathBuf,
                             switch_label: &'static str|
         -> Arc<dyn nomifun_learning::LearningCompleter> {
            match nomifun_ai_agent::archiving_completer::ArchivingCompleter::new_in_dir(
                completer.clone(),
                &dir,
            ) {
                Ok(archiving) => {
                    tracing::info!(
                        run_dir = %archiving.run_dir().display(),
                        switch = switch_label,
                        "learning call archive mounted"
                    );
                    Arc::new(archiving)
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        switch = switch_label,
                        "learning call archive mount failed — continuing unarchived"
                    );
                    completer
                }
            }
        };
        // live 调用档案（rs1，`NOMI_LEARNING_LIVE_ARCHIVE`）：开 = 包
        // ArchivingCompleter，每次管线 LLM 调用一行 JSONL（system/user/
        // response 全文 + per-call usage）落 `observation/learning-live/
        // YYYY-MM-DD/`——按日不按 run（live 无 run 概念；目录取启动日本地
        // 日，跨天滚动随进程重启自然换日，常驻跨天留观察）。行内含 prompt/
        // 回包全文，隐私面要求关臂零写入零建目录（不 mount = 零 IO，不是
        // 只不落盘不采集）。未设臂按渠道缺省：stable 缺省关；dev 渠道
        // （`crate::channel` 非 stable，编译期 NOMI_CHANNEL）缺省 on，供真
        // 机法证随开随查；显式 off 在 dev 里仍是隐私总闸。
        let learning_completer: Arc<dyn nomifun_learning::LearningCompleter> =
            if nomifun_learning::live_archive_enabled_with_unset_default(
                crate::channel::channel() != "stable",
            ) {
                let day_dir = data_dir
                    .join("observation")
                    .join("learning-live")
                    .join(chrono::Local::now().format("%Y-%m-%d").to_string());
                mount_archive(
                    live_learning_completer.clone(),
                    day_dir,
                    "NOMI_LEARNING_LIVE_ARCHIVE=on",
                )
            } else if nomifun_learning::call_archive_enabled() {
                // o2 dev 面（按 run，`learning-dev/run-*/`）原样保留：
                // rs1 开关优先，二者皆开只挂一层——嵌套双层包 = 每调用双
                // 份全文落盘，写放大。
                let obs_root = data_dir.join("observation").join("learning-dev");
                mount_archive(
                    live_learning_completer.clone(),
                    obs_root,
                    "NOMI_LEARNING_CALL_ARCHIVE=on",
                )
            } else {
                live_learning_completer
            };
        // Recover profiles left by an interrupted earlier browser runtime
        // before constructing any Host authority. If ownership/termination
        // cannot be proven, Browser functionality remains degraded for this
        // process: no Hub/provider/MCP/fetcher wiring is published.
        #[cfg(feature = "browser-use")]
        let browser_orphan_recovery = {
            // Recover marker-owned browser processes before any managed Host
            // can launch. The engine validates app/browser PID + executable +
            // full platform creation identity and confirms the process tree is
            // gone before touching disk. Primary and legacy stable profiles
            // retain all data; only their completed ownership marker is
            // cleared. Explicit ephemeral roots may be deleted after proof.
            let browser_data = data_dir.join("browser-data");
            let platform_profiles = browser_data.join("platform-profiles");
            let recovery = tokio::task::spawn_blocking(move || {
                use nomi_browser_engine::profile::{
                    ProfileRecoveryMode, ProfileRecoveryReport, recover_owned_profiles,
                };

                let mut report = ProfileRecoveryReport::default();
                for profiles_root in [
                    browser_data.join("profiles"),
                    platform_profiles.join("anonymous"),
                    platform_profiles.join("replica"),
                    platform_profiles.join("isolated"),
                ] {
                    report.merge(recover_owned_profiles(
                        &profiles_root,
                        ProfileRecoveryMode::DeleteEphemeralProfile,
                    ));
                }
                for stable_root in [
                    browser_data.join("profile"),
                    platform_profiles.join("primary"),
                ] {
                    report.merge(recover_owned_profiles(
                        &stable_root,
                        ProfileRecoveryMode::PreserveStableProfile,
                    ));
                }
                report
            })
            .await;
            let outcome = match recovery {
                Ok(report) => BrowserOrphanRecoveryOutcome::from_report(&report),
                Err(error) => BrowserOrphanRecoveryOutcome::from_join_error(&error),
            };
            match &outcome {
                BrowserOrphanRecoveryOutcome::Safe { summary } => {
                    tracing::info!(
                        %summary,
                        "browser orphan recovery completed safely"
                    );
                }
                BrowserOrphanRecoveryOutcome::Degraded { reason } => {
                    tracing::error!(
                        %reason,
                        "browser startup degraded closed after unsafe orphan recovery"
                    );
                }
            }
            outcome
        };

        // Preference migration is independent from Chromium orphan recovery.
        // Even when Host composition must remain disabled for this process, a
        // successfully read unversioned/legacy display policy is still
        // migrated to the explicit v2 headless lineage. A read failure remains
        // fail-safe and never writes a replacement value.
        #[cfg(feature = "browser-use")]
        let browser_startup_preferences = {
            let preference_repo =
                SqliteClientPreferenceRepository::new(database.pool().clone());
            load_browser_startup_preferences(&preference_repo).await
        };

        // Browser-use MCP is a scoped proxy into the process-wide Hub. Start
        // its issuer only after orphan recovery proved safe. Failure or a
        // degraded recovery disables ACP browser tools without falling back to
        // child-owned Chromium.
        #[cfg(feature = "browser-use")]
        let (browser_mcp_server, browser_mcp_config) = if browser_orphan_recovery.is_safe() {
            match crate::browser_mcp_server::BrowserMcpServer::start().await {
                Ok(server) => {
                    let server = Arc::new(server);
                    let config = server.issuer_config(backend_binary_path_utf8.clone());
                    tracing::info!("Browser MCP scoped proxy started");
                    (Some(server), Some(config))
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "Browser MCP scoped proxy failed to start; ACP browser tools disabled"
                    );
                    (None, None)
                }
            }
        } else {
            (None, None)
        };
        #[cfg(feature = "browser-use")]
        browser_platform_shutdown
            .set_browser_mcp(browser_mcp_server.clone())
            .await;
        #[cfg(not(feature = "browser-use"))]
        let browser_mcp_config = None;
        // Boot-resume: re-fetch snapshot-mode URL sources whose create-time
        // fetch never completed (the app exited mid-run — the source is
        // persisted unstamped before fetching). Spawned after the completer
        // wiring so the chained autogen works; never blocks startup.
        let learning_service = Arc::new(nomifun_learning::LearningService::new(
            database.pool().clone(),
        ));
        learning_service.set_generation_dependencies(
            knowledge_service.clone(),
            learning_completer,
        );
        // 铸名门外部通行名证据（m11，ADR-0030 门内增强）：接线 DDG 无 key
        // 搜索提供方；`NOMI_LEARNING_MINT_RESEARCH=off` = 零搜索零证据 =
        // 现行为。接线失败 = 零搜索（fail-open 同律），只留结构化日志。
        match flowy_web::provider::DuckDuckGoSearchProvider::try_new() {
            Ok(provider) => {
                learning_service.set_mint_search_provider(std::sync::Arc::new(provider));
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "mint research search provider unavailable; zero searches (fail-open)"
                );
            }
        }
        // 学习图生长不再走 agent 循环（ADR-0009）：教练单次调用 + 结构门
        // + AI 概念评审都在 nomifun-learning 内部完成，注入点已删除。
        // Course outline agent engine: the two-loop tool-driven pipeline
        // (generation loop + audit-gated repair loops, `co_*` tool set) for
        // BOTH the kb and description flows; the legacy one-shot pipeline
        // stays as the no-engine fallback.
        learning_service.set_course_outline_engine(Arc::new(
            nomifun_ai_agent::LiveCourseOutlineAgentEngine {
                service: learning_service.clone(),
                deps: nomifun_ai_agent::OneShotDeps {
                    provider_repo: provider_repo.clone()
                        as Arc<dyn nomifun_db::IProviderRepository>,
                    provider_model_repo: provider_model_repo.clone(),
                    encryption_key,
                    workspace: data_dir.clone(),
                },
            },
        ));
        // Lesson content agent engine: the two-loop tool-driven pipeline
        // (document + activities via the `ls_*` tool set, audit-gated
        // publish); the legacy two-stage pipeline stays as the no-engine
        // fallback.
        learning_service.set_lesson_engine(Arc::new(
            nomifun_ai_agent::LiveLessonContentAgentEngine {
                service: learning_service.clone(),
                deps: nomifun_ai_agent::OneShotDeps {
                    provider_repo: provider_repo.clone()
                        as Arc<dyn nomifun_db::IProviderRepository>,
                    provider_model_repo: provider_model_repo.clone(),
                    encryption_key,
                    workspace: data_dir.clone(),
                },
                round_logs: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                // 生产无首轮观测（冒烟存档专用）。
                prompt_observer: None,
                // 生产无 provider 装饰（e4 冒烟瞬断注入专用接缝）。
                provider_decorator: None,
            },
        ));
        // Best-effort WebSocket progress for course/lesson generation —
        // same event bus and authoritative-user pattern as the knowledge
        // emitter; absent a sink (tests, CLI) all emissions are skipped.
        learning_service.set_event_sink(nomifun_learning::LearningEventEmitter::new(
            event_bus.clone(),
            authoritative_user_id.clone(),
        ));
        // 长任务观测旁路（三轮 t2）：begin/finish 两型 JSONL 行落
        // `{data_dir}/observation/learning-tasks.jsonl`（追加式；写失败
        // 静默降级，绝不阻断任务）。与 ArchivingCompleter 观测面同目录约定。
        {
            let observation_dir = data_dir.join("observation");
            learning_service.set_generation_task_observer(Arc::new(move |line: &str| {
                use std::io::Write;
                let _ = std::fs::create_dir_all(&observation_dir);
                let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(observation_dir.join("learning-tasks.jsonl"))
                else {
                    return;
                };
                let _ = writeln!(file, "{line}");
            }));
        }
        // Tutorial seed is TEMPORARILY DISABLED: first-boot creation of the
        // "Flowy 使用指南" knowledge base and the "学习模块上手指南" example
        // course is paused while its value is under review (uncertain the
        // preset content is useful, and the feature changes too fast to keep
        // a frozen asset in sync). Flip TUTORIAL_SEED_ENABLED to `true` to
        // re-enable.
        const TUTORIAL_SEED_ENABLED: bool = false;
        if TUTORIAL_SEED_ENABLED {
            if let Err(error) = learning_service.seed_tutorial_content(&data_dir).await {
                tracing::warn!(%error, "tutorial learning content seed failed; continuing");
            }
        }

        // Knowledge MCP server: gives ACP sessions with bound knowledge bases
        // search/read and policy-gated write tools over a stdio bridge. It owns
        // a domain-separated root issuer kept in this process; each managed
        // child receives only short-lived signed user/session/workspace/base/tool
        // claims. Wired to the SAME singleton KnowledgeService the routes use
        // (held as a Weak), mirroring the requirement server.
        // Failure is non-fatal — sessions then lack `knowledge_search` (graceful
        // degradation identical to having no mounted bases).
        let (knowledge_mcp_server, knowledge_mcp_config) =
            match nomifun_knowledge::KnowledgeMcpServer::start().await {
                Ok(mut srv) => {
                    srv.set_service(&knowledge_service).await;
                    let config = srv.issuer_config(backend_binary_path_utf8.clone());
                    if let Err(error) = srv
                        .start_external_broker(
                            config.clone(),
                            authoritative_user_id.to_string(),
                        )
                        .await
                    {
                        tracing::warn!(%error, "secure external knowledge MCP broker failed to start");
                    }
                    tracing::info!(port = config.port(), "Knowledge MCP server started");
                    (Some(srv), Some(config))
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Knowledge MCP server failed to start; scoped knowledge_search tool disabled");
                    (None, None)
                }
            };

        // Singleton terminal service (owns the live PTY map). Shared between the
        // terminal routes and the AutoWork runner's terminal driver.
        let terminal_repo: Arc<dyn nomifun_db::ITerminalRepository> =
            Arc::new(SqliteTerminalRepository::new(database.pool().clone()));
        let terminal_service = Arc::new(TerminalService::new(
            terminal_repo,
            TerminalEventEmitter::new(event_bus.clone()),
            work_dir.clone(),
        ));
        // Wire the scoped knowledge-search MCP into terminal launches: a
        // terminal whose cwd has mounted bases gets the real knowledge_search
        // tool injected into the native CLI (claude/codex), same bridge as ACP.
        // Config dir is platform-private (under data_dir), never the user cwd.
        if let Some(cfg) = knowledge_mcp_config.clone() {
            terminal_service.with_knowledge_mcp_config(cfg, data_dir.join("terminal-mcp"));
        }
        // Wire the scoped requirement MCP into terminal launches: agent CLIs
        // (claude/codex) get the requirement_complete/requirement_update_status
        // tools injected as a stdio bridge, scoped to the terminal's own id +
        // owner_kind=terminal. Unknown CLIs/shell are unaffected (apply_enhancement
        // skips rendering for them). Mirrors the knowledge MCP wiring above.
        #[cfg(feature = "runtime")]
        if let Some(cfg) = requirement_mcp_config.clone() {
            terminal_service.with_requirement_mcp_config(cfg);
        }
        // Wire the auto-title completer: a terminal session's first turn (agent
        // CLIs) is summarized into a short work-content title via the default
        // provider/model (same resolution as `LiveKnowledgeCompleter` above).
        // Shell sessions / no provider fall back to the first input line, so this
        // is best-effort and never blocks a launch.
        terminal_service.with_title_completer(Arc::new(nomifun_ai_agent::LiveTerminalTitleCompleter {
            provider_repo: provider_repo.clone(),
            provider_model_repo: provider_model_repo.clone(),
            encryption_key,
            workspace: data_dir.clone(),
        }));
        // Start the terminal lifecycle server (house pattern, 4th instance):
        // native CLI hooks (claude --settings / codex -c hooks) POST turn/tool/
        // notification events to it via the `nomicore terminal-hook` shim, and it
        // broadcasts them per terminal_id. Failure is non-fatal — terminals then
        // simply lack lifecycle events (graceful degradation). The backend binary
        // path is needed so injected hook commands invoke `<bin> terminal-hook`.
        match TerminalLifecycleServer::start().await {
            Ok(srv) => {
                tracing::info!(port = srv.http_port(), "Terminal lifecycle server started");
                terminal_service.with_terminal_lifecycle(
                    std::sync::Arc::new(srv),
                    backend_binary_path_utf8.clone(),
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, "Terminal lifecycle server failed to start; terminal hooks disabled");
            }
        };

        // Boot reconciliation: flip ghost 'running' rows (PTYs that died with the
        // previous app run — `live` is empty here) to 'exited'. This makes the
        // state honest so the frontend shows the relaunch entry + replays
        // persisted scrollback instead of a black screen, and a cron-bound
        // terminal's fire-time `live` check takes the relaunch path rather than
        // writing to a dead handle. Runs before cron init (in build_module_states).
        if let Err(e) = terminal_service.reconcile_on_boot().await {
            tracing::warn!(error = %e, "terminal boot reconciliation failed");
        }
        // Debounced scrollback persistence loop so terminal output history
        // survives a restart (dirty live sessions only; never per chunk).
        // Start it only after all remaining fallible composition steps succeed.
        // The task owns a clone of TerminalService, which in turn owns the
        // TerminalLifecycleServer Arc; starting it here would keep the
        // lifecycle listener alive if a later startup step returned an error.

        // Companion service (nomi companion): built BEFORE the agent factory so the
        // factory gets the companion memory sink (recall/save memory tools for
        // companion_session conversations). The companion router state reuses this same
        // instance via `services.companion_service`. Runtime-only: the
        // `store-core` profile hosts no companion (doc `53` §3.6).
        #[cfg(feature = "runtime")]
        let companion_completer: Arc<dyn nomifun_companion::learner::CompanionCompleter> =
            Arc::new(nomifun_companion::learner::LiveCompanionCompleter {
                provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
                provider_model_repo: provider_model_repo.clone(),
                encryption_key,
                workspace: data_dir.clone(),
            });
        let provider_lifecycle = Arc::new(nomifun_common::ProviderLifecycleBarrier::new());
        #[cfg(feature = "runtime")]
        let companion_service = nomifun_companion::CompanionService::start_with_provider_lifecycle(
            &data_dir,
            event_bus.clone(),
            authoritative_user_id.as_ref(),
            companion_completer,
            skill_paths.clone(),
            Some(provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>),
            Some(provider_lifecycle.clone()),
        )
        .await
        .map_err(|e| anyhow::anyhow!("companion service start failed: {e}"))?;

        // R4: 空 roster 幂等创建一个名为 Flowy、使用 Bolt 外观的伙伴；已有伙伴不重复建
        #[cfg(feature = "runtime")]
        if let Some(flowy) = companion_service.ensure_default_companion().await
            .map_err(|e| anyhow::anyhow!("default companion initialization failed: {e}"))? {
            tracing::info!(companion_id = %flowy.companion_id, "default companion 'Flowy' (bolt) durably created and visible");
        }

        let appearance_service = nomifun_appearance::AppearanceService::open(&data_dir)
            .map_err(|e| anyhow::anyhow!("appearance service start failed: {e}"))?;

        // 学习结算入账桥（j05 统一账）：学习线 XP 结算落账后授予生效默认
        // 伙伴（事件 id 幂等去重在 companion store 层；companion 写失败不
        // 回滚学习账，余额滞后由学习线真相兜底）。无伙伴的 profile 不挂桥。
        #[cfg(feature = "runtime")]
        learning_service.set_companion_xp_sink(Arc::new(LearningCompanionXpBridge {
            companions: companion_service.clone(),
        }));

        // 客服独立域 (customer-service domain): agents/notes/bindings CRUD
        // service + the stateless concurrent dialogue engine. The engine's
        // LLM turns go through the generic one-shot entry whose tool table is
        // fixed at construction to three read-only tools — no workspace mount,
        // no runtime registry, no Conversation. Runtime-only in the app graph.
        #[cfg(feature = "runtime")]
        let customer_service_repo: Arc<dyn nomifun_db::ICustomerServiceRepository> =
            Arc::new(nomifun_db::SqliteCustomerServiceRepository::new(
                database.pool().clone(),
            ));
        #[cfg(feature = "runtime")]
        let customer_service_service = Arc::new(
            nomifun_customer_service::CustomerServiceService::new(customer_service_repo.clone()),
        );
        #[cfg(feature = "runtime")]
        let cs_dialogue_engine = Arc::new(nomifun_customer_service::CsDialogueEngine::new(
            customer_service_repo,
            knowledge_service.clone(),
            Arc::new(nomifun_customer_service::LiveTurnRunner {
                deps: nomifun_ai_agent::OneShotDeps {
                    provider_repo: provider_repo.clone()
                        as Arc<dyn nomifun_db::IProviderRepository>,
                    provider_model_repo: provider_model_repo.clone(),
                    encryption_key,
                    workspace: data_dir.clone(),
                },
            }),
        ));

        // 创意工坊 (Creative Workshop) + 生成引擎 (creation): the workshop service
        // owns canvas/asset index rows + on-disk docs/binaries; the creation
        // service owns the media generation task queue. Both are plain repo-backed
        // services (no agent-factory dependency), constructed here alongside the
        // other singletons and reused by the router states.
        let workshop_service = nomifun_workshop::WorkshopService::start_with_provider_lifecycle(
            &data_dir,
            Arc::new(nomifun_db::SqliteWorkshopRepository::new(database.pool().clone())),
            provider_lifecycle.clone(),
        );
        // Workshop/Creation managed-data audits are fail-closed for those
        // features, but Guid/first paint does not need them. Kick them off in
        // the background (Workshop first, then Creation) so socket readiness
        // is not blocked on a full canvas/task scan. Routes await the same
        // OnceCell gates before serving.
        tracing::info!(
            elapsed_ms = boot.elapsed().as_millis(),
            "startup: AppServices workshop service constructed (audit deferred)"
        );
        // The generation engine delegates model execution to the unified
        // invoke layer (provider/model/protocol resolution + adapters live
        // there), runs over a proxy-aware HTTP client, and reads/writes canvas
        // assets through the workshop bridge (AssetSource/AssetSink — no crate
        // cycle). Boot reconcile runs in the background after Workshop audit.
        let creation_http = nomifun_net::http_client();
        // Unified multimodal invoke layer (P1): one process-wide singleton over
        // the catalog repos + the same proxy-aware HTTP client. The creation
        // engine and `/api/tts` consume it; later tasks (health probes) reuse
        // this exact instance.
        let model_invoke_service = Arc::new(nomifun_model_invoke::ModelInvokeService::new(
            Arc::new(nomifun_db::SqliteProviderRepository::new(database.pool().clone())),
            Arc::new(nomifun_db::SqliteProviderModelRepository::new(database.pool().clone())),
            Arc::new(nomifun_db::SqliteProviderConnectionRepository::new(database.pool().clone())),
            encryption_key,
            creation_http.clone(),
            nomifun_model_invoke::AdapterRegistry::new(nomifun_model_invoke::default_adapters()),
        ));
        let creation_asset_bridge = Arc::new(crate::workshop_bridge::WorkshopAssetBridge::new(
            data_dir.clone(),
            Arc::new(nomifun_db::SqliteWorkshopRepository::new(database.pool().clone())),
        ));
        let creation_service = nomifun_creation::CreationService::builder(Arc::new(
            nomifun_db::SqliteCreationTaskRepository::new(database.pool().clone()),
        ))
        .with_http(creation_http.clone())
        .with_invoke(model_invoke_service.clone())
        .with_asset_source(creation_asset_bridge.clone())
        .with_asset_sink(creation_asset_bridge)
        .with_boot_prerequisite({
            let workshop = workshop_service.clone();
            Arc::new(move || {
                let workshop = workshop.clone();
                Box::pin(async move { workshop.ensure_boot_ready().await })
            })
        })
        .build();
        {
            let workshop = workshop_service.clone();
            let creation = creation_service.clone();
            tokio::spawn(async move {
                let started = Instant::now();
                if let Err(error) = workshop.ensure_boot_ready().await {
                    tracing::error!(
                        elapsed_ms = started.elapsed().as_millis(),
                        %error,
                        "startup: background Workshop boot audit failed; Workshop/Creation routes stay fail-closed"
                    );
                    creation
                        .fail_boot_ready(format!(
                            "creation boot blocked by Workshop audit failure: {error}"
                        ))
                        .await;
                    return;
                }
                match creation.ensure_boot_ready().await {
                    Ok(()) => tracing::info!(
                        elapsed_ms = started.elapsed().as_millis(),
                        "startup: background Workshop+Creation boot completed"
                    ),
                    Err(error) => tracing::error!(
                        elapsed_ms = started.elapsed().as_millis(),
                        %error,
                        "startup: background Creation boot failed; Creation routes stay fail-closed"
                    ),
                }
            });
        }
        tracing::info!(
            elapsed_ms = boot.elapsed().as_millis(),
            "startup: AppServices creation service constructed (audit/reconcile deferred)"
        );

        // Conversation turn settlement is deliberately NOT performed here.
        // AppServices construction runs before the exclusive server-lock
        // authority is revalidated, before the boot-frozen unsettled snapshot
        // exists, and before the durable agent-process registry is reaped.
        // Settling a persisted `running` row at this point would release a
        // generation whose old owner may still execute elsewhere (remote,
        // external gateway, or an unproven local child). The proof-aware sweep
        // in router startup owns every destructive settlement instead.

        // Headless seed: bind a Remote access token to the default companion so an
        // operator can configure the front door via env on a headless server.
        // (Desktop mints per-companion tokens via /api/webui/companions/{id}/access-token.)
        // Companion-bound, so absent from the `store-core` profile.
        #[cfg(feature = "runtime")]
        if let Ok(seed) = std::env::var("NOMIFUN_COMPANION_TOKEN") {
            let seed = seed.trim();
            if !seed.is_empty() && companion_token_validator.resolve(seed).is_none() {
                match companion_service.default_companion_id().await {
                    Some(default_id) => {
                        let default_id = nomifun_common::CompanionId::parse(default_id)
                            .map_err(|error| anyhow::anyhow!("default companion has invalid id: {error}"))?;
                        let hash = nomifun_auth::token_sha256_hex(seed);
                        if let Err(e) = companion_token_repo
                            .upsert_for_companion(&default_id, &hash)
                            .await
                        {
                            tracing::warn!("failed to persist NOMIFUN_COMPANION_TOKEN seed: {e}");
                        }
                        companion_token_validator.insert_token(default_id.clone(), hash);
                        tracing::info!(
                            "Remote access token seeded from NOMIFUN_COMPANION_TOKEN, bound to default companion {default_id}"
                        );
                    }
                    None => tracing::warn!(
                        "NOMIFUN_COMPANION_TOKEN set but no companion exists to bind it to; create a companion first"
                    ),
                }
            }
        }

        // Expose the provider repo on AppServices (mint-time model guard reads it)
        // before it is moved into the agent factory below.
        let provider_repo_for_services: Arc<dyn IProviderRepository> =
            provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>;

        // Seed authoritative capability profiles for any provider models that
        // lack one (multimodal model hub). Best-effort: never blocks boot on
        // error, and does not need to finish before the socket is ready.
        {
            let provider_repo = provider_repo_for_services.clone();
            let provider_model_repo = provider_model_repo.clone();
            tokio::spawn(async move {
                let started = Instant::now();
                reconcile_model_profiles(&provider_repo, &provider_model_repo).await;
                tracing::info!(
                    elapsed_ms = started.elapsed().as_millis(),
                    "startup: background model-profile reconcile completed"
                );
            });
        }

        let poi_service = Arc::new(
            nomifun_poi::PoiService::new(data_dir.join("poi"))
                .map_err(|e| anyhow::anyhow!("Failed to open POI service: {e}"))?,
        );
        let insights_service = Arc::new(
            nomifun_insights::InsightsService::new(data_dir.join("insights"))
                .map_err(|e| anyhow::anyhow!("Failed to open insights service: {e}"))?,
        );

        // One-time legacy speech-preference migration: pre-provider-catalog
        // configs that still embed a raw openai/deepgram credential (and have
        // no provider_id) are disabled and de-credentialed. Best-effort:
        // never blocks boot on error.
        {
            let preference_repo =
                SqliteClientPreferenceRepository::new(database.pool().clone());
            migrate_legacy_speech_preference(&preference_repo).await;
        }

        #[cfg(feature = "browser-use")]
        let browser_lane_provider_slot =
            nomifun_ai_agent::BrowserLaneClientProviderSlot::new();

        // Host-backed `nomi_delegate`: created here because the Agent factory
        // below is its first consumer, installed by
        // `router::state::build_agent_execution_engine` once the facade exists.
        let delegate_sink_provider_slot =
            nomifun_ai_agent::factory::delegate::DelegateSinkProviderSlot::new();

        // SSH remote sessions: ONE process-level connection pool, built here
        // because the agent factory below is its first consumer and the host-book
        // routes plus the conversation-delete cascade must receive this very
        // handle. A second pool would supervise sockets nobody is talking to while
        // reporting status for the ones the operator can see. Host keys are learned
        // into the operator's own ~/.ssh/known_hosts.
        let ssh_pool = {
            let repo = Arc::new(nomifun_db::SqliteSshHostRepository::new(
                database.pool().clone(),
            )) as Arc<dyn nomifun_db::ISshHostRepository>;
            let known_hosts = dirs::home_dir()
                .unwrap_or_else(|| data_dir.clone())
                .join(".ssh")
                .join("known_hosts");
            nomifun_ssh::SshConnectionPool::new(
                nomifun_ssh::SshHostService::new(repo, encryption_key),
                known_hosts,
                nomifun_ssh::SshEventEmitter::new(event_bus.clone()),
            )
        };

        // Meeting audio (L1 + E1): SQLite-backed session service, live capture
        // runtime, and in-process event fan-out onto the owner's WS channel.
        let meeting_repo = Arc::new(nomifun_db::SqliteMeetingRepository::new(
            database.pool().clone(),
        )) as Arc<dyn nomifun_db::IMeetingRepository>;
        let meeting_service = nomifun_audio::MeetingSessionService::new(meeting_repo);
        let meeting_runtime =
            Arc::new(nomifun_audio::MeetingRuntime::new(meeting_service.clone()));
        let meeting_listen = Arc::new(nomifun_audio::MeetingListenService::new());
        let _meeting_event_fanout = nomifun_audio::spawn_meeting_event_bridge(
            meeting_service.clone(),
            event_bus.clone(),
        );
        let _meeting_listen_fanout =
            meeting_listen.spawn_event_loop(meeting_service.subscribe());

        // LAN robot gateway. Everything that does not need a
        // `ConversationService` is built here so the device face and the OTA
        // response are live the moment a listener comes up; the accept loop is
        // attached during router assembly. A failure is domain-local: the
        // desktop boots without robot support rather than not at all.
        // Robot sessions are companion conversations, so the `store-core`
        // profile builds no gateway at all.
        #[cfg(feature = "runtime")]
        let robot = match crate::robot_wiring::RobotServices::build(
            &data_dir,
            authoritative_user_id.as_ref(),
            event_bus.clone(),
            model_invoke_service.clone(),
            companion_service.clone(),
            provider_repo_for_services.clone(),
            provider_model_repo.clone(),
            Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
                database.pool().clone(),
            )),
            encryption_key,
        )
        .await
        {
            Ok(services) => Some(Arc::new(services)),
            Err(error) => {
                tracing::error!(%error, "robot: gateway unavailable this boot");
                None
            }
        };

        #[cfg(feature = "managed-search")]
        let (managed_web, search_provider, extract_coordinator) = resolve_managed_web_binding(
            capabilities.managed_search,
            capabilities.managed_extract,
            |managed_extract| {
                nomifun_ai_agent::ManagedWebHandle::keyless_default(managed_extract)
                    .map_err(|error| error.to_string())
            },
            || {
                nomifun_ai_agent::ManagedWebHandle::ddg_only()
                    .map_err(|error| error.to_string())
            },
        );
        #[cfg(not(feature = "managed-search"))]
        let (search_provider, extract_coordinator) = (
            nomifun_ai_agent::SearchProviderBinding::DefaultDdg,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault,
        );

        // Host-owned tool policy, read once at startup from the same agent-store
        // config file (`[tools]`), mirroring `[memory]`. Only the dedicated
        // Store host opts in: the desktop and web hosts read the same file for
        // providers/marketplaces, and adopting its tool policy there would
        // silently narrow their sessions too. `AGENT_STORE_TOOLS` (JSON) takes
        // precedence over the file, so a spawned host — the SDK's
        // `launchHarness` via `SpawnOptions.env` — picks its own toolset.
        let tools_env = std::env::var(TOOLS_ENV).ok();
        let tool_policy = resolve_host_tool_policy(
            config.adopt_store_tool_policy,
            config.agent_store_config_path.as_deref(),
            tools_env.as_deref(),
        );
        if config.adopt_store_tool_policy {
            // Syntactic problems are host-level and knowable now, so report them
            // once here instead of on every session build. Whether an entry
            // matches a *registered* tool depends on the session's wiring and is
            // reported by the registry at bootstrap.
            for warning in tool_policy.syntax_warnings() {
                tracing::warn!(target: "agent_store_tools", "{warning}");
            }
            tracing::info!(
                target: "agent_store_tools",
                enabled = tool_policy.enabled.len(),
                disabled = tool_policy.disabled.len(),
                unrestricted = tool_policy.is_unrestricted(),
                "agent-store [tools] policy adopted for this host"
            );
        }

        // Host-owned built-in-memory master switch, read once at startup from
        // the same file (`[memory] enabled`). Same host gating and same
        // fail-open rule as `[tools]` directly above. It is deliberately
        // separate from `[memory] distill_enabled`, which `apps/agent-store`
        // installs unconditionally via `set_distill_host_override` and which
        // only governs the post-answer distillation call — this one also covers
        // the system-prompt memory section, the `remember` tool and citation
        // write-back. Leaving it at `true` (the default) keeps every host
        // byte-for-byte unchanged.
        let memory_enabled = resolve_host_memory_enabled(
            config.adopt_store_tool_policy,
            config.agent_store_config_path.as_deref(),
        );
        if config.adopt_store_tool_policy && !memory_enabled {
            tracing::info!(
                target: "agent_store_memory",
                "agent-store [memory] enabled = false adopted: the built-in memory system is off \
                 for this host (no prompt section, no `remember`, no distillation, no citation reflow)"
            );
        }

        // Host-owned connector call policy, read at startup from the same file
        // (`[connector_proxy]`, doc `24` §5.1). Same host gating as `[tools]`:
        // only the dedicated Store host exposes a call proxy. Inside an enabled
        // table `allow` narrows and `deny` subtracts, so the operator's own
        // config is the whole story — including the case where they narrowed a
        // stale spelling, which `warnings()` names out loud (doc `26` §4.4).
        // `AGENT_STORE_CONNECTOR_PROXY` (JSON) precedes the file so a spawned
        // host gets the policy it asked for.
        let proxy_env = std::env::var(CONNECTOR_PROXY_ENV).ok();
        let connector_proxy_policy = resolve_connector_proxy_policy(
            config.adopt_store_tool_policy,
            config.agent_store_config_path.as_deref(),
            proxy_env.as_deref(),
        );
        if config.adopt_store_tool_policy && connector_proxy_policy.is_enabled() {
            tracing::info!(
                target: "agent_store_connector_proxy",
                "connector call proxy enabled for this host"
            );
            // Once per boot, like the `mcp.json` report below: whether a call
            // reaches a connector is per-session work, but *what the policy
            // allows* is a single fact — and the permissive default is
            // invisible without being said out loud.
            for warning in connector_proxy_policy.warnings() {
                tracing::warn!(target: "agent_store_connector_proxy", "{warning}");
            }
        }

        // Host-owned expert **definition export** gate (`[expert_export]`, doc
        // `32` §6.2). Read here for the same reason as the two above: it is a
        // host fact decided at startup, not a per-request lookup.
        //
        // Unlike `[connector_proxy]` this table only *subtracts*, so it adopts
        // the `[tools]` failure direction (fail-open) and the default is "on".
        // That default is invisible without being said out loud, so it is logged
        // once per boot.
        let export_env = std::env::var(EXPERT_EXPORT_ENV).ok();
        let expert_export_policy = resolve_expert_export_policy(
            config.adopt_store_tool_policy,
            config.agent_store_config_path.as_deref(),
            export_env.as_deref(),
        );
        if config.adopt_store_tool_policy {
            tracing::info!(
                target: "agent_store_expert_export",
                enabled = expert_export_policy.is_enabled(),
                "expert definition export gate resolved for this host"
            );
        }

        // Host-owned MCP server declarations, read once at startup from
        // `mcp.json` next to the same config file (`20` §7.9 / `21` D14). Same
        // host gating as `[tools]`, and the same "report once here" posture:
        // whether a declared server actually connects is per-session work.
        let (mcp_declarations, declaration_warnings) = resolve_host_mcp_declarations(
            config.adopt_store_mcp_declarations,
            config.agent_store_config_path.as_deref(),
        );
        if config.adopt_store_mcp_declarations {
            for warning in &declaration_warnings {
                tracing::warn!(target: "agent_store_mcp", "{warning}");
            }
            tracing::info!(
                target: "agent_store_mcp",
                declared = mcp_declarations.servers.len(),
                enabled = mcp_declarations.enabled_servers().count(),
                refused = mcp_declarations.rejected.len(),
                "agent-store mcp.json declarations adopted for this host"
            );
            // Once per boot, not once per session: whether a declared server
            // connects is per-session work, but *what was declared* — the
            // directory a stdio child will run in, how many tools each filter
            // admits, and whether a credential is named at all — is a single
            // fact. A surprising `cwd` is otherwise invisible until the child
            // misbehaves.
            for server in mcp_declarations.servers.iter() {
                tracing::debug!(
                    target: "agent_store_mcp",
                    server = %server.name,
                    transport = server.transport_kind(),
                    enabled = server.enabled,
                    cwd = ?server.cwd,
                    enabled_tools = server.enabled_tools.as_ref().map(Vec::len),
                    disabled_tools = server.disabled_tools.as_ref().map(Vec::len),
                    bearer_token_env_var = ?server.bearer_token_env_var,
                    request_timeout_secs = ?server.request_timeout_secs,
                    startup_timeout_secs = ?server.startup_timeout_secs,
                    "agent-store declared MCP server"
                );
            }
        }

        // Companion seams for the agent factory. The `store-core` profile hosts
        // no companion, so every seam degrades to `None` with the same field
        // types (doc `53` §3.6).
        #[cfg(feature = "runtime")]
        let (companion_sink, companion_skill_sink, companion_prompt, companion_summon) = (
            Some(companion_service.memory_sink()),
            Some(companion_service.skill_sink()),
            Some(companion_service.clone() as Arc<dyn nomifun_ai_agent::CompanionPromptProvider>),
            Some(companion_service.clone() as Arc<dyn nomifun_ai_agent::CompanionSummonProvider>),
        );
        #[cfg(not(feature = "runtime"))]
        let (
            companion_sink,
            companion_skill_sink,
            companion_prompt,
            companion_summon,
        ): (
            Option<Arc<dyn nomifun_ai_agent::CompanionMemorySink>>,
            Option<Arc<dyn nomifun_ai_agent::CompanionSkillSink>>,
            Option<Arc<dyn nomifun_ai_agent::CompanionPromptProvider>>,
            Option<Arc<dyn nomifun_ai_agent::CompanionSummonProvider>>,
        ) = (None, None, None, None);

        let factory = build_agent_factory(AgentFactoryDeps {
            // Cloned: the same policy is kept on `AppServices` so the host's
            // resolved policy is inspectable (doctor/logs) without rebuilding it.
            tool_policy: tool_policy.clone(),
            // Same posture: the host's built-in-memory master switch is threaded
            // by value (never a process-global) so concurrently built sessions
            // cannot leak it into each other.
            memory_enabled,
            // Same deal for the declarations: the factory consumes one clone and
            // `AppServices` keeps the other for read views / diagnostics.
            mcp_declarations: mcp_declarations.clone(),
            // Host composition: the desktop and web hosts install the embedded
            // (synchronous) deployment; a host that owns the durable execution
            // facade sets `--no-embedded-agent-execution`, so its sessions expose
            // that facade instead (see `apps/agent-store`).
            embedded_agent_execution: config.install_embedded_agent_execution,
            delegate_sink_provider: Some(delegate_sink_provider_slot.clone()),
            authoritative_user_id: authoritative_user_id.clone(),
            search_provider,
            extract_coordinator,
            skill_manager: AcpSkillManager::new(skill_paths.clone()),
            skill_discovery: Some(Arc::new(SqliteSkillDiscoveryRepository::new(
                database.pool().clone(),
            ))),
            remote_agent_repo,
            provider_repo,
            provider_model_repo: provider_model_repo.clone(),
            encryption_key,
            agent_registry: agent_registry.clone(),
            acp_agent_service: acp_agent_service.clone(),
            data_dir: data_dir.clone(),
            work_dir: work_dir.clone(),
            backend_binary_path: backend_binary_path.clone(),
            #[cfg(feature = "runtime")]
            requirement_mcp_config: requirement_mcp_config.clone(),
            #[cfg(not(feature = "runtime"))]
            requirement_mcp_config: None,
            // Scoped knowledge-search MCP. Populated only when the server started
            // above; the assembler further gates injection on bound bases, so a
            // session without mounts never sees the tool. Independent of the
            // gateway config — this token never grants gateway reach.
            knowledge_mcp_config: knowledge_mcp_config.clone(),
            gateway_mcp_config: gateway_mcp_config.clone(),
            open_mcp_config: open_mcp_config.clone(),
            computer_mcp_config: computer_mcp_config.clone(),
            browser_mcp_config: browser_mcp_config.clone(),
            #[cfg(feature = "browser-use")]
            browser_lane_provider: Some(browser_lane_provider_slot.clone()),
            client_prefs: Some(Arc::new(nomifun_db::SqliteClientPreferenceRepository::new(
                database.pool().clone(),
            ))
                as Arc<dyn nomifun_db::IClientPreferenceRepository>),
            // System settings repo: lets the nomi factory read the app UI language
            // live per build so every nomi session thinks and replies in the app's
            // language instead of the old hardcoded Chinese (mirrors client_prefs).
            settings_repo: Some(Arc::new(nomifun_db::SqliteSettingsRepository::new(
                database.pool().clone(),
            )) as Arc<dyn nomifun_db::ISettingsRepository>),
            mcp_server_repo: Some(mcp_server_repo),
            mcp_oauth_service: Some(mcp_oauth_service),
            #[cfg(feature = "runtime")]
            requirement_sink: Some(requirement_sink),
            #[cfg(not(feature = "runtime"))]
            requirement_sink: None,
            // Native cron tools: agent schedules/lists/deletes its own recurring
            // prompts. The closure resolves the process CronService lazily (it is
            // registered at startup in router/state.rs, after this factory is
            // built), so by the time a conversation runs the agent the service is
            // present. (Phase 4 platform synergy)
            #[cfg(feature = "cron")]
            cron_sink_factory: Some(Arc::new(|user_id: &str, conversation_id: &str| {
                nomifun_cron::sink::cron_sink_for(
                    user_id.to_string(),
                    conversation_id.to_string(),
                )
            })),
            #[cfg(not(feature = "cron"))]
            cron_sink_factory: None,
            // G3 meeting tools: same MeetingSession as HTTP / tray. Capture start
            // is Desktop-only (`capture_allowed`); headless/web still get list/get/
            // search but meeting.start rejects.
            meeting_sink_factory: {
                let meeting_service = meeting_service.clone();
                let meeting_runtime = meeting_runtime.clone();
                let meeting_listen = meeting_listen.clone();
                let meetings_root = data_dir.join("meetings");
                let capture_allowed = matches!(
                    capabilities.runtime_capabilities.runtime,
                    nomifun_api_types::RuntimeKind::Desktop
                );
                Some(Arc::new(move |user_id: &str, conversation_id: &str| {
                    nomifun_ai_agent::LiveMeetingSink::new(
                        meeting_service.clone(),
                        meeting_runtime.clone(),
                        meeting_listen.clone(),
                        meetings_root.clone(),
                        user_id,
                        conversation_id,
                        capture_allowed,
                    )
                    .into_arc()
                })
                    as Arc<
                        dyn Fn(&str, &str) -> Arc<dyn nomifun_ai_agent::MeetingSink> + Send + Sync,
                    >)
            },
            meeting_listen_context_factory: {
                let meeting_listen = meeting_listen.clone();
                Some(Arc::new(move |conversation_id: &str| {
                    nomifun_ai_agent::LiveMeetingListenContextSink::new(
                        meeting_listen.clone(),
                        conversation_id,
                    )
                    .into_arc()
                })
                    as Arc<
                        dyn Fn(&str) -> Arc<dyn nomifun_ai_agent::MeetingListenContextSink>
                            + Send
                            + Sync,
                    >)
            },
            companion_sink,
            // Companion self-evolved skill auto-use (`companion_skill` tool + per-turn
            // when_to_use injection). Only registered for companion sessions (factory gates).
            companion_skill_sink,
            // Live knowledge_search sink: registers the retrieval tool over the
            // shared KnowledgeService. The field's declared type
            // `Option<Arc<dyn KnowledgeRetrievalSink>>` drives the unsized
            // coercion, so no explicit `dyn` annotation is needed here.
            knowledge_retrieval: Some(Arc::new(nomifun_ai_agent::LiveKnowledgeRetrievalSink {
                service: knowledge_service.clone(),
            })),
            // Live knowledge_write (回血) sink: registers the native write-back
            // tool over the same KnowledgeService. Gated downstream on bound
            // bases + write-back enabled, so a read-only session never sees it.
            knowledge_writeback: Some(Arc::new(nomifun_ai_agent::LiveKnowledgeWritebackSink {
                service: knowledge_service.clone(),
            })),
            // Live learning-course sink: registers the native
            // learning_generate_course tool over the shared LearningService so
            // the agent can write markdown into a mounted base (knowledge_write)
            // and then turn that base into a course. Gated downstream on
            // owner authority + mounted bases.
            learning_course: Some(Arc::new(nomifun_ai_agent::LiveLearningCourseSink {
                service: learning_service.clone(),
            })),
            companion_prompt,
            // In-session companion summon (spec §设计 B): skills + selected
            // memories of one companion loaded read-only into work sessions
            // whose `extra.summon` is present (factory gates authority).
            companion_summon,
            // SSH remote sessions: the factory dials through the one process pool,
            // so a runtime rebuilt by a model switch rejoins the conversation's
            // existing link instead of opening (and abandoning) a second one.
            ssh_provider: Some(Arc::new(ssh_pool.clone())
                as Arc<dyn nomifun_ai_agent::SshBackendProvider>),
            poi_service: Some(poi_service.clone()),
            // Goal persistence: running Nomi sessions snapshot their goal here
            // and restore-inject it at the next session build.
            goal_repo: Some(Arc::new(nomifun_db::SqliteGoalRepository::new(database.pool().clone()))),
        });

        // Agent factory is now wired. Future extension/custom agents
        // that get written to `agent_metadata` will show up after the
        // relevant service calls `AgentRegistry::hydrate`.
        let runtime_registry_concrete = Arc::new(
            InMemoryAgentRuntimeRegistry::new(factory)
                .with_nomi_session_directory(data_dir.join("nomi-sessions")),
        );
        let agent_runtime_registry: Arc<dyn AgentRuntimeRegistry> = runtime_registry_concrete.clone();
        let runtime_registry_delete_hook: Arc<dyn OnConversationDelete> = runtime_registry_concrete;
        let conversation_runtime_state = Arc::new(ConversationRuntimeStateService::default());

        #[cfg(feature = "runtime")]
        let media_service = Arc::new(
            nomifun_media::MediaApiService::new(data_dir.clone())
                .map_err(|e| anyhow::anyhow!("Failed to open media service: {e}"))?,
        );
        #[cfg(feature = "runtime")]
        let vimax_service = Arc::new(
            nomifun_vimax::VimaxApiService::new(data_dir.clone())
                .map_err(|e| anyhow::anyhow!("Failed to open vimax service: {e}"))?,
        );
        #[cfg(feature = "runtime")]
        let briefing_service = {
            let briefing_api = nomifun_briefing::BriefingApiService::new(data_dir.clone())
                .map_err(|e| anyhow::anyhow!("Failed to open briefing service: {e}"))?;
            briefing_api.attach_voice(
                model_invoke_service.clone(),
                Arc::new(SqliteClientPreferenceRepository::new(database.pool().clone())),
                Arc::new(SqliteProviderModelRepository::new(database.pool().clone())),
            );
            Arc::new(briefing_api)
        };
        #[cfg(feature = "runtime")]
        let video_canvas_service = nomifun_canvas::CanvasService::new(data_dir.clone());
        let cloud_service = Arc::new(
            nomifun_cloud::CloudService::new_with_host(
                data_dir.clone(),
                capabilities.runtime_capabilities.runtime,
            )
            .map_err(|e| anyhow::anyhow!("Failed to open cloud service: {e}"))?,
        );

        // Persist the last-known catalog for the model selector; refresh the
        // upstream Flowy catalog in the background so an authenticated boot
        // does not wait on the network before the socket is ready.
        if cloud_service.is_authenticated().await {
            let gateway = cloud_service.gateway_config_snapshot();
            let provider_repo = provider_repo_for_services.clone();
            let provider_model_repo = provider_model_repo.clone();
            let client_preference_repo: Arc<dyn IClientPreferenceRepository> =
                Arc::new(SqliteClientPreferenceRepository::new(database.pool().clone()));
            let data_dir = cloud_service.data_dir().to_path_buf();
            let server = gateway.server.clone();
            tokio::spawn(async move {
                let started = Instant::now();
                match nomifun_cloud::sync_flowy_builtin_provider(
                    &provider_repo,
                    &provider_model_repo,
                    &encryption_key,
                    &server,
                    &data_dir,
                )
                .await
                {
                    Ok(sync) => {
                        if sync.synced {
                            if let Err(error) = nomifun_cloud::migrate_free_model_preferences(
                                &provider_repo,
                                &provider_model_repo,
                                &client_preference_repo,
                            )
                            .await
                            {
                                tracing::warn!(
                                    %error,
                                    "startup: failed to migrate active free-model preferences to Flowy Cloud"
                                );
                            }
                        }
                        tracing::info!(
                            elapsed_ms = started.elapsed().as_millis(),
                            synced = sync.synced,
                            effective_model_tier = sync.effective_model_tier,
                            "startup: background Flowy catalog sync finished"
                        );
                    }
                    Err(e) => tracing::warn!(
                        elapsed_ms = started.elapsed().as_millis(),
                        "Failed to sync Flowy built-in provider on startup: {e}"
                    ),
                }
            });
        }
        tracing::info!(
            elapsed_ms = boot.elapsed().as_millis(),
            "startup: AppServices cloud service ready (catalog sync deferred)"
        );

        let catalog_bus = event_bus.clone();
        let on_herdsman_catalog_changed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            catalog_bus.broadcast(nomifun_api_types::WebSocketMessage::new(
                "provider.catalog-changed",
                serde_json::json!({ "source": "herdsman" }),
            ));
        });
        let herdsman_connection = nomifun_system::start_herdsman_connection(
            provider_repo_for_services.clone(),
            provider_model_repo.clone(),
            encryption_key,
            on_herdsman_catalog_changed,
        );

        let services = Self {
            database,
            _boot_reconciliation_authority: None,
            provider_lifecycle,
            authoritative_user_id,
            jwt_service: Arc::new(JwtService::new(secret.clone())),
            user_repo,
            companion_token_repo,
            companion_token_validator,
            provider_repo: provider_repo_for_services,
            managed_model_service,
            _managed_model_server: managed_model_server,
            _managed_model_refresh_task: managed_model_refresh_task,
            _herdsman_connection: herdsman_connection,
            provider_model_repo: provider_model_repo.clone(),
            cookie_config: Arc::new(CookieConfig::from_env()),
            qr_token_store: Arc::new(QrTokenStore::new()),
            ws_manager: Arc::new(WebSocketManager::new()),
            event_bus,
            agent_runtime_registry,
            #[cfg(feature = "managed-search")]
            managed_web,
            conversation_runtime_state,
            runtime_registry_delete_hook: Some(runtime_registry_delete_hook),
            agent_registry,
            conversation_repo,
            execution_conversation_boundary,
            #[cfg(feature = "runtime")]
            requirement_service,
            system_notifier_slot,
            terminal_service,
            ssh_pool,
            meeting_service,
            meeting_runtime,
            meeting_listen,
            _meeting_event_fanout,
            _meeting_listen_fanout,
            #[cfg(feature = "runtime")]
            robot,
            acp_session_sync: acp_agent_service,
            jwt_secret_raw: secret,
            encryption_key,
            data_dir,
            work_dir,
            work_dir_is_cli_override,
            agent_store_config_path: config.agent_store_config_path.clone(),
            adopt_store_mcp_declarations: config.adopt_store_mcp_declarations,
            tool_policy,
            connector_proxy_policy,
            expert_export_policy,
            mcp_declarations,
            delegate_sink_provider_slot,
            runtime_capabilities: capabilities.runtime_capabilities,
            auth_policy,
            local_trust_secret,
            app_version,
            skill_paths,
            #[cfg(feature = "runtime")]
            requirement_mcp_config,
            #[cfg(feature = "runtime")]
            _requirement_mcp_server: requirement_mcp_server,
            gateway_mcp_config,
            #[cfg(feature = "gateway")]
            _gateway_mcp_server: gateway_mcp_server,
            _knowledge_mcp_server: knowledge_mcp_server,
            #[cfg(feature = "runtime")]
            companion_service,
            appearance_service,
            #[cfg(feature = "runtime")]
            customer_service_service,
            #[cfg(feature = "runtime")]
            cs_dialogue_engine,
            workshop_service,
            creation_service,
            model_invoke_service,
            knowledge_service,
            learning_service,
            poi_service,
            insights_service,
            #[cfg(feature = "runtime")]
            media_service,
            #[cfg(feature = "runtime")]
            vimax_service,
            #[cfg(feature = "runtime")]
            briefing_service,
            #[cfg(feature = "runtime")]
            video_canvas_service,
            cloud_service,
            #[cfg(feature = "browser-use")]
            browser_session_hub: None,
            browser_platform_shutdown,
            #[cfg(feature = "browser-use")]
            _browser_lane_provider_slot: browser_lane_provider_slot,
            #[cfg(feature = "browser-use")]
            _browser_mcp_server: browser_mcp_server,
            #[cfg(feature = "browser-use")]
            _browser_platform_tasks: None,
        };

        if let Err(error) = nomifun_system::ClientPrefService::with_installation_store(
            Arc::new(SqliteClientPreferenceRepository::new(services.database.pool().clone())),
            &services.data_dir,
        )
        .ensure_os_language_default_from_host()
        .await
        {
            tracing::warn!(
                error = %error,
                "failed to seed UI language from the host OS locale"
            );
        }

        tracing::info!(
            elapsed_ms = boot.elapsed().as_millis(),
            "startup: AppServices constructed"
        );

        #[cfg(feature = "browser-use")]
        {
            if !browser_orphan_recovery.permits_host_composition() {
                let BrowserOrphanRecoveryOutcome::Degraded { reason } =
                    &browser_orphan_recovery
                else {
                    unreachable!("unsafe Browser recovery outcome must be degraded");
                };
                tracing::error!(
                    %reason,
                    "Browser Hub composition skipped; all Browser entry points remain fail-closed"
                );
                services.terminal_service.spawn_scrollback_flusher();
                tokio::spawn(
                    Arc::clone(&services.knowledge_service).resume_pending_source_fetches(),
                );
                return Ok(services);
            }

            let BrowserStartupPreferences {
                display_mode,
                source,
                full_power,
                persistent_login,
            } = browser_startup_preferences;
            let storage_state = nomi_browser_engine::load_storage_state(
                &nomi_browser_engine::shared_storage_state_path(&services.data_dir),
                &services.encryption_key,
            )
            .and_then(|state| state.to_json().ok());
            let startup_identity_snapshot = storage_state.clone();
            let engine_config = nomi_browser_engine::EngineConfig {
                data_dir: services.data_dir.join("browser-data"),
                bundled_dir: crate::browser_resource::bundled_chrome_dir(),
                // Host visibility is assigned by the Hub's identity-aware
                // HostLaunchRequest. Keep the template headless so a future
                // non-Primary launch cannot inherit external-window state.
                headful: false,
                chrome_source: nomi_browser_engine::ChromeSource::from_source_str(&source),
                workspace_dir: Some(services.work_dir.clone()),
                evaluate_full_power: full_power,
                evaluate_persistent_login: persistent_login,
                storage_state,
                ..Default::default()
            };
            let secret_source = nomi_browser::BrowserSecretSource {
                vault_path: nomifun_secret::shared_vault_path(&services.data_dir),
                key: services.encryption_key,
            };
            let factory = nomi_browser::ManagedEngineHostFactory::new(engine_config)
                .with_identity_vault(
                    nomi_browser_engine::shared_storage_state_path(&services.data_dir),
                    services.encryption_key,
                )
                // F6 (裁决⑤): the same vault also feeds the HOST egress
                // allowlist, so managed lanes enforce the allow_etld1 the
                // standalone path enforces (and secret injection stays gated
                // on that enforced list).
                .with_secret_source(secret_source.clone())
                .with_lane_policy(Arc::new(move |tool| {
                    tool.secret_source(secret_source.clone())
                }));
            let mut hub_config = nomifun_browser_platform::HubConfig {
                // Hub applies this preference only to Primary identity when
                // constructing HostLaunchRequest; Anonymous/Replica/Isolated
                // Hosts remain headless even in external display mode.
                headful: primary_host_is_headful(display_mode),
                ..Default::default()
            };
            // Restore policy before Hub construction so admission and operation
            // limits are correct before any runtime can open its first Lane.
            let browser_preferences =
                nomifun_db::SqliteClientPreferenceRepository::new(services.database.pool().clone());
            hub_config.resource_policy =
                crate::router::browser_management::restore_persisted_resource_policy(
                    &browser_preferences,
                    hub_config.resource_policy,
                )
                .await;
            let hub = Arc::new(nomifun_browser_platform::BrowserSessionHub::new(
                Arc::new(factory),
                hub_config,
            ));
            if let Some(payload) = startup_identity_snapshot {
                if let Err(error) = hub.publish_identity_snapshot(
                    nomifun_browser_platform::IdentitySnapshotPayload::from_json(payload),
                    persisted_identity_seed_coverage(),
                ) {
                    tracing::warn!(
                        code = ?error.code,
                        "persisted canonical browser identity could not be seeded into the Hub"
                    );
                }
            }
            let browser_fetcher = Arc::new(nomifun_ai_agent::BrowserFetcher::new(
                Arc::clone(&hub),
                services.authoritative_user_id.to_string(),
            ));
            services
                .knowledge_service
                .set_render_fetcher(browser_fetcher);
            let services = services.with_browser_session_hub(hub).await?;
            services.terminal_service.spawn_scrollback_flusher();
            tokio::spawn(
                Arc::clone(&services.knowledge_service).resume_pending_source_fetches(),
            );
            return Ok(services);
        }

        #[cfg(not(feature = "browser-use"))]
        {
            services.terminal_service.spawn_scrollback_flusher();
            tokio::spawn(
                Arc::clone(&services.knowledge_service).resume_pending_source_fetches(),
            );
            Ok(services)
        }
    }
}

async fn close_database_after_browser_platform_cleanup<F, Fut>(
    browser_cleanup: anyhow::Result<()>,
    close_database: F,
) -> anyhow::Result<()>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    browser_cleanup?;
    close_database().await;
    Ok(())
}

/// Ensure every provider catalog model has an authoritative capability
/// profile on its [`nomifun_db::ProviderModelRow`]. Since migration 016 the
/// rows ARE the catalog, so this is a pure backfill pass: unprofiled
/// membership rows (`tasks == "[]"`, `source == "inferred"`) get tasks/traits
/// from the name/platform heuristic; existing profiles (incl. user overrides)
/// are left untouched. Best-effort — logs and returns on any error so boot
/// never fails on profile reconciliation.
async fn reconcile_model_profiles(
    provider_repo: &Arc<dyn IProviderRepository>,
    provider_model_repo: &Arc<dyn IProviderModelRepository>,
) {
    let providers = match provider_repo.list().await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("model-profile reconcile: failed to list providers: {e}");
            return;
        }
    };
    let mut seeded = 0usize;
    for provider in &providers {
        if nomifun_common::managed_free_models_disabled(&provider.platform) {
            continue;
        }
        match nomifun_system::seed_inferred_provider_models(
            provider_model_repo.as_ref(),
            &provider.provider_id,
            &provider.platform,
        )
        .await
        {
            Ok(count) => seeded += count,
            Err(error) => tracing::warn!(
                provider_id = %provider.provider_id,
                error = %error,
                "model-profile reconcile failed"
            ),
        }
    }
    if seeded > 0 {
        tracing::info!("model-profile reconcile: seeded {seeded} inferred profile(s)");
    }
}

/// Preference keys holding the speech-to-text tool config, in the order the
/// shell reads them (`nomifun-shell` STT route: namespaced key first, then
/// the pre-namespacing legacy fallback key).
const SPEECH_PREFERENCE_KEYS: [&str; 2] = ["tools.speechToText", "speechToText"];

/// One-time boot migration for pre-provider-catalog speech configs.
///
/// Legacy speech preferences embedded raw `openai`/`deepgram` credential
/// blocks instead of referencing a catalog provider (`provider_id`). The
/// invoke layer only executes catalog-backed models — the shell STT route
/// already rejects such configs with a "re-select your speech provider"
/// error — so a stored config that still carries an embedded credential but
/// no `provider_id` is rewritten here: `enabled` is forced to `false` and the
/// embedded blocks are removed. All other fields (`model`, `language`,
/// `auto_send`, ...) are preserved so the user only has to re-select a
/// provider in Settings.
///
/// Idempotent: after the rewrite no embedded credential remains, so the next
/// boot leaves the value untouched. Credential-less `openai`/`deepgram`
/// shells (the frontend historically persisted empty-key blocks for
/// unconfigured providers) are NOT legacy and keep their existing
/// "not configured" behavior; configs that already carry a `provider_id` are
/// never touched. Best-effort — logs and returns on any error so boot never
/// fails on this migration.
async fn migrate_legacy_speech_preference<R>(preference_repo: &R)
where
    R: IClientPreferenceRepository + ?Sized,
{
    let rows = match preference_repo.get_by_keys(&SPEECH_PREFERENCE_KEYS).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %error,
                "legacy speech preference migration: could not read preferences; skipping"
            );
            return;
        }
    };
    for row in rows {
        let Some(rewritten) = rewrite_legacy_speech_preference(&row.value) else {
            continue;
        };
        match preference_repo
            .upsert_batch(&[(row.key.as_str(), rewritten.as_str())])
            .await
        {
            Ok(()) => tracing::info!(
                key = row.key.as_str(),
                "legacy speech config disabled and its embedded credential removed; \
                 re-select the speech provider in Settings to re-enable speech recognition"
            ),
            Err(error) => tracing::warn!(
                key = row.key.as_str(),
                %error,
                "legacy speech preference migration: rewrite failed; value left untouched"
            ),
        }
    }
}

/// Pure rewrite rule for [`migrate_legacy_speech_preference`].
///
/// Returns the replacement JSON when `value` is a legacy embedded-credential
/// speech config — an object with no `provider_id` (absent or `null`) whose
/// `openai` or `deepgram` block carries a non-empty `api_key` — and `None`
/// when the stored value must be left untouched (already-migrated, catalog
/// mode, credential-less shells, or anything unparseable).
fn rewrite_legacy_speech_preference(value: &str) -> Option<String> {
    let mut parsed: serde_json::Value = serde_json::from_str(value).ok()?;
    let object = parsed.as_object_mut()?;
    if object.get("provider_id").is_some_and(|id| !id.is_null()) {
        return None;
    }
    let has_embedded_credential = ["openai", "deepgram"].iter().any(|block| {
        object
            .get(*block)
            .and_then(|block| block.get("api_key"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|api_key| !api_key.trim().is_empty())
    });
    if !has_embedded_credential {
        return None;
    }
    object.remove("openai");
    object.remove("deepgram");
    object.insert("enabled".to_owned(), serde_json::Value::Bool(false));
    Some(parsed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};    #[cfg(feature = "browser-use")]
    use std::sync::atomic::AtomicBool;
    #[cfg(feature = "browser-use")]
    use std::time::Duration;

    #[cfg(feature = "browser-use")]
    use async_trait::async_trait;
    #[cfg(feature = "browser-use")]
    use nomifun_db::{DbError, models::ClientPreference};
    #[cfg(feature = "browser-use")]
    use nomifun_browser_platform::{
        BrowserErrorCode, BrowserHostDriver, BrowserHostFactory, BrowserHostId,
        BrowserIdentityMode, BrowserLaneDriver, BrowserOperation,
        BrowserOperationResult, BrowserPlatformError, DriverOperationContext, HostLaunchRequest,
        HostLifecycleState, HubConfig, LaneFreezeOutcome, LaneLaunchRequest,
        SnapshotComponentCoverage,
    };
    #[cfg(feature = "browser-use")]
    use tokio::sync::{Notify, Semaphore};

    /// `[memory] enabled` follows the same adoption contract as `[tools]`: only
    /// the host that opted in lets the shared file switch its memory system off.
    #[test]
    fn host_memory_switch_is_adopted_only_by_the_host_that_opts_in() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[memory]\nenabled = false\n").unwrap();

        // Not opted in: the file is readable and does contain `[memory]`, but the
        // host ignores it (the desktop/web hosts point at the same path).
        assert!(
            resolve_host_memory_enabled(false, Some(&path)),
            "a host that did not opt in must keep its memory system"
        );

        // Opted in: the switch is adopted.
        assert!(!resolve_host_memory_enabled(true, Some(&path)));
    }

    /// A broken or absent file must keep memory ON rather than silently
    /// stripping it (fail-open, mirroring the tool policy).
    #[test]
    fn host_memory_switch_fails_open_when_the_file_is_unusable() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("absent.toml");
        assert!(resolve_host_memory_enabled(true, Some(&missing)));

        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "not = = toml\n").unwrap();
        assert!(resolve_host_memory_enabled(true, Some(&broken)));

        // No path at all (tests / hosts without the convention).
        assert!(resolve_host_memory_enabled(true, None));

        // A file that is fine but declares nothing relevant.
        let plain = dir.path().join("plain.toml");
        std::fs::write(&plain, "default_model = \"octo/coral\"\n").unwrap();
        assert!(resolve_host_memory_enabled(true, Some(&plain)));
    }

    /// The desktop/web hosts share `~/.agent-store/config.toml` with the Store
    /// host for providers and marketplaces. A `[tools]` table in that file must
    /// therefore not narrow *their* sessions: only the host that opted in
    /// (`apps/agent-store`) adopts it.
    #[test]
    fn tool_policy_is_adopted_only_by_the_host_that_opts_in() {        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[tools]\ndisabled = [\"remember\"]\ncomputer = false\n\n[tools.domains]\ncron = false\n",
        )
        .unwrap();

        // Not opted in: the file is readable and does contain `[tools]`, but the
        // host ignores it.
        let ignored = resolve_host_tool_policy(false, Some(&path), None);
        assert!(ignored.is_unrestricted(), "{ignored:?}");

        // Opted in: the policy is adopted.
        let adopted = resolve_host_tool_policy(true, Some(&path), None);
        assert_eq!(adopted.disabled, vec!["remember".to_owned()]);
        assert!(!adopted.computer);
        assert!(!adopted.domains.cron);
        assert!(adopted.domains.meeting, "undeclared switches stay on");
        assert!(adopted.web, "undeclared switches stay on");
    }

    /// A broken or absent file must fall back to the permissive default rather
    /// than stripping the host's tool surface (fail-open by design).
    #[test]
    fn tool_policy_fails_open_when_the_file_is_unusable() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("absent.toml");
        assert!(resolve_host_tool_policy(true, Some(&missing), None).is_unrestricted());

        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "not = = toml\n").unwrap();
        assert!(resolve_host_tool_policy(true, Some(&broken), None).is_unrestricted());

        // No path at all (tests / hosts without the convention).
        assert!(resolve_host_tool_policy(true, None, None).is_unrestricted());

        // A file with no `[tools]` table is the pre-policy shape.
        let plain = dir.path().join("plain.toml");
        std::fs::write(&plain, "default_model = \"opencode/mimo\"\n").unwrap();
        assert!(resolve_host_tool_policy(true, Some(&plain), None).is_unrestricted());
    }

    /// `AGENT_STORE_TOOLS` is what lets a caller spawning its own host pick the
    /// toolset. It **replaces** the file's table wholesale, so it can switch a
    /// family the file turned off back on, and every key it does not name falls
    /// back to the permissive default rather than inheriting the file's value.
    #[test]
    fn tool_policy_env_replaces_the_file_policy() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[tools]\nbrowser = false\n\n[tools.domains]\nknowledge = false\nmedia = false\n",
        )
        .unwrap();

        // The file alone: all three are off.
        let from_file = resolve_host_tool_policy(true, Some(&path), None);
        assert!(!from_file.browser && !from_file.domains.knowledge && !from_file.domains.media);

        // The env document replaces it. `browser` comes back on (impossible
        // under the subtractive overlay rule, which is the point), `media` stays
        // off because the document says so, and `knowledge` — never mentioned —
        // returns to the permissive default instead of inheriting the file's
        // `false`.
        let policy = resolve_host_tool_policy(
            true,
            Some(&path),
            Some(r#"{"browser":true,"domains":{"media":false}}"#),
        );
        assert!(policy.browser, "env may widen: {policy:?}");
        assert!(!policy.domains.media, "{policy:?}");
        assert!(policy.domains.knowledge, "{policy:?}");

        // `{}` is the explicit "permissive default" spelling.
        let everything = resolve_host_tool_policy(true, Some(&path), Some("{}"));
        assert!(everything.is_unrestricted(), "{everything:?}");
    }

    /// The env override rides the same opt-in as the file: a host that never
    /// adopted `[tools]` cannot be narrowed through the environment either.
    #[test]
    fn tool_policy_env_requires_the_same_opt_in_as_the_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "default_model = \"opencode/mimo\"\n").unwrap();

        let ignored = resolve_host_tool_policy(false, Some(&path), Some(r#"{"computer":false}"#));
        assert!(ignored.is_unrestricted(), "{ignored:?}");
    }

    /// An unusable value falls back to the file — never a silently narrowed
    /// surface, and an empty value means "unset" rather than "deny everything".
    #[test]
    fn tool_policy_env_falls_back_to_the_file_when_unusable() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[tools]\ncomputer = false\n").unwrap();

        // Reading the file is what `!computer` proves: the permissive default
        // would have left it on.
        let malformed = resolve_host_tool_policy(true, Some(&path), Some("not json"));
        assert!(!malformed.computer, "{malformed:?}");
        let blank = resolve_host_tool_policy(true, Some(&path), Some("   "));
        assert!(!blank.computer, "{blank:?}");

        // Unusable value and no usable file at all: the permissive default.
        let missing = dir.path().join("absent.toml");
        assert!(
            resolve_host_tool_policy(true, Some(&missing), Some("not json")).is_unrestricted()
        );
    }

    /// Same ownership rule for the MCP declaration file: it is read only by the
    /// host that opted in, and it is resolved as the sibling of the config file.
    #[test]
    fn mcp_declarations_are_adopted_only_by_the_host_that_opts_in() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "default_model = \"opencode/mimo\"\n").unwrap();
        std::fs::write(
            dir.path().join("mcp.json"),
            r#"{ "mcpServers": { "filesystem": { "command": "npx", "args": ["-y", "srv"] } } }"#,
        )
        .unwrap();

        // Not opted in: the sibling is readable, and still ignored.
        let (ignored, warnings) = resolve_host_mcp_declarations(false, Some(&path));
        assert!(ignored.is_empty(), "{ignored:?}");
        assert!(warnings.is_empty(), "an ignored file must not warn: {warnings:?}");

        // Opted in: the declaration is adopted.
        let (adopted, warnings) = resolve_host_mcp_declarations(true, Some(&path));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(adopted.servers.len(), 1);
        assert_eq!(adopted.enabled_servers().count(), 1);
        assert_eq!(adopted.servers[0].name, "filesystem");
        assert_eq!(adopted.servers[0].transport_kind(), "stdio");
    }

    /// A declared `cwd` is resolved against the directory holding `mcp.json`, not
    /// against the host's own working directory: one file has to mean one
    /// directory on every launch, and the engine only ever receives an absolute
    /// path (it is applied to the child process at spawn).
    #[test]
    fn declared_cwd_is_resolved_against_the_declaration_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "").unwrap();
        let absolute = std::env::temp_dir().join("mcp-absolute-cwd");
        std::fs::write(
            dir.path().join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "relative": { "command": "npx", "cwd": "servers/fs" },
                    "absolute": { "command": "npx", "cwd": absolute.to_string_lossy() }
                }
            })
            .to_string(),
        )
        .unwrap();

        let (declarations, warnings) = resolve_host_mcp_declarations(true, Some(&config));
        assert!(warnings.is_empty(), "{warnings:?}");

        let cwd = |name: &str| {
            declarations
                .servers
                .iter()
                .find(|server| server.name == name)
                .expect("server must be present")
                .cwd
                .clone()
        };
        let expected_relative = dir.path().join("servers/fs").to_string_lossy().into_owned();
        assert_eq!(
            cwd("relative").as_deref(),
            Some(expected_relative.as_str()),
            "a relative cwd belongs to the declaration file"
        );
        let expected_absolute = absolute.to_string_lossy().into_owned();
        assert_eq!(
            cwd("absolute").as_deref(),
            Some(expected_absolute.as_str()),
            "an absolute cwd is kept verbatim"
        );
    }

    /// A broken file, a bad entry or no file at all must declare **nothing**
    /// (never a widened surface, never a change to existing behaviour), and the
    /// reason must be reportable once at startup.
    #[test]
    fn mcp_declarations_fail_open_to_nothing_declared() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "").unwrap();

        // Absent file: the normal state, and not a warning.
        let (absent, warnings) = resolve_host_mcp_declarations(true, Some(&config));
        assert!(absent.is_empty());
        assert!(warnings.is_empty(), "{warnings:?}");

        // Unparseable file: nothing declared, one actionable warning.
        std::fs::write(dir.path().join("mcp.json"), "{ not json").unwrap();
        let (broken, warnings) = resolve_host_mcp_declarations(true, Some(&config));
        assert!(broken.is_empty());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("mcp.json"), "{warnings:?}");

        // A rejected entry keeps its siblings and reports only itself.
        std::fs::write(
            dir.path().join("mcp.json"),
            r#"{ "mcpServers": {
                 "good": { "command": "npx" },
                 "bad":  { "command": "npx", "headers": { "X": "1" } }
               } }"#,
        )
        .unwrap();
        let (mixed, warnings) = resolve_host_mcp_declarations(true, Some(&config));
        assert_eq!(mixed.servers.len(), 1);
        assert_eq!(mixed.servers[0].name, "good");
        assert_eq!(mixed.rejected.len(), 1);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("bad") && warnings[0].contains("`headers`"),
            "{warnings:?}"
        );

        // No path at all (tests / hosts without the convention).
        let (none, warnings) = resolve_host_mcp_declarations(true, None);
        assert!(none.is_empty());
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[cfg(feature = "browser-use")]
    #[derive(Default)]
    struct BrowserPreferenceTestRepository {
        rows: std::sync::Mutex<Vec<ClientPreference>>,
        writes: std::sync::Mutex<Vec<(String, String)>>,
        fail_reads: AtomicBool,
    }

    #[cfg(feature = "browser-use")]
    impl BrowserPreferenceTestRepository {
        fn with_rows(rows: &[(&str, &str)]) -> Self {
            Self {
                rows: std::sync::Mutex::new(
                    rows.iter()
                        .enumerate()
                        .map(|(index, (key, value))| ClientPreference {
                            id: index as i64 + 1,
                            key: (*key).to_owned(),
                            value: (*value).to_owned(),
                            updated_at: 0,
                        })
                        .collect(),
                ),
                ..Default::default()
            }
        }

        fn failing_reads() -> Self {
            Self {
                fail_reads: AtomicBool::new(true),
                ..Default::default()
            }
        }

        fn writes(&self) -> Vec<(String, String)> {
            self.writes
                .lock()
                .expect("browser preference write probe poisoned")
                .clone()
        }
    }

    #[cfg(feature = "browser-use")]
    #[async_trait]
    impl IClientPreferenceRepository for BrowserPreferenceTestRepository {
        async fn get_all(&self) -> Result<Vec<ClientPreference>, DbError> {
            self.get_by_keys(&[]).await
        }

        async fn get_by_keys(&self, keys: &[&str]) -> Result<Vec<ClientPreference>, DbError> {
            if self.fail_reads.load(Ordering::Acquire) {
                return Err(DbError::Init("synthetic preference read failure".to_owned()));
            }
            let rows = self
                .rows
                .lock()
                .expect("browser preference row probe poisoned");
            if keys.is_empty() {
                return Ok(rows.clone());
            }
            Ok(rows
                .iter()
                .filter(|row| keys.contains(&row.key.as_str()))
                .cloned()
                .collect())
        }

        async fn upsert_batch(&self, entries: &[(&str, &str)]) -> Result<(), DbError> {
            self.writes
                .lock()
                .expect("browser preference write probe poisoned")
                .extend(
                    entries
                        .iter()
                        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
                );
            Ok(())
        }

        async fn delete_keys(&self, _keys: &[&str]) -> Result<(), DbError> {
            Ok(())
        }
    }

    #[cfg(feature = "browser-use")]
    struct ShutdownProbe {
        launches: AtomicUsize,
        shutdown_calls: AtomicUsize,
        fail_shutdowns_remaining: AtomicUsize,
        block_shutdown: AtomicBool,
        shutdown_release: Semaphore,
        shutdown_changed: Notify,
    }

    #[cfg(feature = "browser-use")]
    impl ShutdownProbe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                launches: AtomicUsize::new(0),
                shutdown_calls: AtomicUsize::new(0),
                fail_shutdowns_remaining: AtomicUsize::new(0),
                block_shutdown: AtomicBool::new(false),
                shutdown_release: Semaphore::new(0),
                shutdown_changed: Notify::new(),
            })
        }

        async fn wait_for_shutdown_calls(&self, expected: usize) {
            loop {
                if self.shutdown_calls.load(Ordering::Acquire) >= expected {
                    return;
                }
                self.shutdown_changed.notified().await;
            }
        }
    }

    #[cfg(feature = "browser-use")]
    struct PlatformShutdownStepProbe {
        label: &'static str,
        failure_message: &'static str,
        calls: AtomicUsize,
        completions: AtomicUsize,
        fail_calls_remaining: AtomicUsize,
        block: AtomicBool,
        release: Semaphore,
        changed: Notify,
        events: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[cfg(feature = "browser-use")]
    impl PlatformShutdownStepProbe {
        fn new(
            label: &'static str,
            failure_message: &'static str,
            events: Arc<std::sync::Mutex<Vec<String>>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                label,
                failure_message,
                calls: AtomicUsize::new(0),
                completions: AtomicUsize::new(0),
                fail_calls_remaining: AtomicUsize::new(0),
                block: AtomicBool::new(false),
                release: Semaphore::new(0),
                changed: Notify::new(),
                events,
            })
        }

        fn step(self: &Arc<Self>) -> BrowserShutdownStep {
            let probe = Arc::clone(self);
            BrowserShutdownStep::new(self.label, move || {
                let probe = Arc::clone(&probe);
                async move { probe.run().await }
            })
        }

        async fn run(&self) -> Result<(), String> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            self.record("start");
            self.changed.notify_waiters();
            if self.block.load(Ordering::Acquire) {
                let permit = self
                    .release
                    .acquire()
                    .await
                    .map_err(|_| format!("{} test release closed", self.label))?;
                permit.forget();
            }
            self.record("finish");
            self.completions.fetch_add(1, Ordering::AcqRel);
            self.changed.notify_waiters();

            if self
                .fail_calls_remaining
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                return Err(self.failure_message.to_owned());
            }
            Ok(())
        }

        fn record(&self, phase: &str) {
            self.events
                .lock()
                .expect("platform shutdown event log poisoned")
                .push(format!("{}:{phase}", self.label));
        }

        async fn wait_for_calls(&self, expected: usize) {
            self.wait_for_counter(&self.calls, expected).await;
        }

        async fn wait_for_completions(&self, expected: usize) {
            self.wait_for_counter(&self.completions, expected).await;
        }

        async fn wait_for_counter(&self, counter: &AtomicUsize, expected: usize) {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let changed = self.changed.notified();
                    if counter.load(Ordering::Acquire) >= expected {
                        return;
                    }
                    changed.await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "{} did not reach expected count {expected}; calls={}, completions={}",
                    self.label,
                    self.calls.load(Ordering::Acquire),
                    self.completions.load(Ordering::Acquire)
                )
            });
        }

        fn release_one(&self) {
            self.release.add_permits(1);
        }
    }

    #[cfg(feature = "browser-use")]
    struct ShutdownTestLane;

    #[cfg(feature = "browser-use")]
    #[async_trait]
    impl BrowserLaneDriver for ShutdownTestLane {
        async fn execute(
            &self,
            _operation: BrowserOperation,
            _context: DriverOperationContext,
        ) -> Result<BrowserOperationResult, BrowserPlatformError> {
            Ok(BrowserOperationResult::default())
        }

        async fn close(&self) -> Result<(), BrowserPlatformError> {
            Ok(())
        }

        async fn freeze(&self) -> Result<LaneFreezeOutcome, BrowserPlatformError> {
            Ok(LaneFreezeOutcome::Unsupported)
        }
    }

    #[cfg(feature = "browser-use")]
    struct ShutdownTestHost {
        host_id: BrowserHostId,
        epoch: u64,
        probe: Arc<ShutdownProbe>,
    }

    #[cfg(feature = "browser-use")]
    #[async_trait]
    impl BrowserHostDriver for ShutdownTestHost {
        fn host_id(&self) -> BrowserHostId {
            self.host_id.clone()
        }

        fn epoch(&self) -> u64 {
            self.epoch
        }

        fn state(&self) -> HostLifecycleState {
            HostLifecycleState::Running
        }

        async fn open_lane(
            &self,
            _request: LaneLaunchRequest,
        ) -> Result<Arc<dyn BrowserLaneDriver>, BrowserPlatformError> {
            Ok(Arc::new(ShutdownTestLane))
        }

        async fn shutdown(&self) -> Result<(), BrowserPlatformError> {
            self.probe.shutdown_calls.fetch_add(1, Ordering::AcqRel);
            self.probe.shutdown_changed.notify_waiters();
            if self.probe.block_shutdown.load(Ordering::Acquire) {
                let permit = self
                    .probe
                    .shutdown_release
                    .acquire()
                    .await
                    .map_err(|_| BrowserPlatformError::shutting_down())?;
                permit.forget();
            }
            if self
                .probe
                .fail_shutdowns_remaining
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                return Err(BrowserPlatformError::new(
                    BrowserErrorCode::BrowserUnavailable,
                    "synthetic shutdown failure",
                    true,
                    "retry",
                ));
            }
            Ok(())
        }
    }

    #[cfg(feature = "browser-use")]
    struct ShutdownTestFactory {
        probe: Arc<ShutdownProbe>,
    }

    #[cfg(feature = "browser-use")]
    #[async_trait]
    impl BrowserHostFactory for ShutdownTestFactory {
        async fn launch(
            &self,
            request: HostLaunchRequest,
        ) -> Result<Arc<dyn BrowserHostDriver>, BrowserPlatformError> {
            self.probe.launches.fetch_add(1, Ordering::AcqRel);
            Ok(Arc::new(ShutdownTestHost {
                host_id: request.host_id,
                epoch: request.browser_epoch,
                probe: Arc::clone(&self.probe),
            }))
        }
    }

    #[cfg(feature = "browser-use")]
    async fn shutdown_coordinator_fixture(
    ) -> (
        BrowserShutdownCoordinator,
        Arc<ShutdownProbe>,
        Arc<nomifun_browser_platform::BrowserSessionHub>,
    ) {
        use std::collections::BTreeSet;

        let probe = ShutdownProbe::new();
        let hub = Arc::new(nomifun_browser_platform::BrowserSessionHub::new(
            Arc::new(ShutdownTestFactory {
                probe: Arc::clone(&probe),
            }),
            HubConfig::default(),
        ));
        let owner = hub
            .issue_owner_lease("user", Some("conversation".to_owned()), "runtime")
            .unwrap();
        let client = hub
            .bind(nomifun_browser_platform::CallerIdentity {
                user_id: "user".to_owned(),
                conversation_id: Some("conversation".to_owned()),
                runtime_instance_id: "runtime".to_owned(),
                agent_id: Some("fixture".to_owned()),
                companion_id: None,
                execution_id: None,
                step_id: None,
                attempt_id: None,
                remote_connection_id: None,
                surface: nomifun_browser_platform::BrowserSurface::Native,
                owner_lease_id: owner.lease_id,
                capability_expires_at_ms: u64::MAX,
                allowed_operations: BTreeSet::from([
                    nomifun_browser_platform::BrowserOperationKind::Manage,
                ]),
            })
            .unwrap();
        client
            .open(
                Some("shutdown-fixture"),
                BrowserIdentityMode::Primary,
                None,
            )
            .await
            .unwrap();

        (
            BrowserShutdownCoordinator::new(Arc::clone(&hub)),
            probe,
            hub,
        )
    }

    #[cfg(feature = "browser-use")]
    #[test]
    fn browser_display_mode_migration_is_authoritative_and_persistable() {
        // Only a versioned explicit user choice is preserved.
        assert_eq!(
            resolve_browser_display_mode(Some("headless"), Some("2")),
            ("headless", false)
        );
        assert_eq!(
            resolve_browser_display_mode(Some("external"), Some("\"2\"")),
            ("external", false)
        );
        // Every unversioned historical value converges once to the silent
        // default, including the previous inferred external setting.
        assert_eq!(
            resolve_browser_display_mode(Some("external"), None),
            ("headless", true)
        );
        assert_eq!(
            resolve_browser_display_mode(Some("headless"), Some("1")),
            ("headless", true)
        );
        assert_eq!(
            resolve_browser_display_mode(None, None),
            ("headless", true)
        );
        // Missing or invalid mode under the current marker is repaired.
        assert_eq!(
            resolve_browser_display_mode(Some("embedded"), Some("2")),
            ("headless", true)
        );
        assert_eq!(
            resolve_browser_display_mode(Some("invalid"), Some("2")),
            ("headless", true)
        );
        assert_eq!(
            resolve_browser_display_mode(None, Some("2")),
            ("headless", true),
            "a marker without a valid mode fails safe to silent headless"
        );
        assert_eq!(
            resolve_browser_display_mode(Some("  \"headless\"  "), Some("  \"2\"  ")),
            ("headless", false)
        );
        // Only the user's explicit external policy launches a visible
        // Primary Host; everything else stays truly headless.
        assert!(primary_host_is_headful("external"));
        assert!(!primary_host_is_headful("headless"));
        assert!(!primary_host_is_headful("embedded"));
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_display_mode_read_failure_never_persists_a_default() {
        let repo = BrowserPreferenceTestRepository::failing_reads();

        assert_eq!(
            load_browser_startup_preferences(&repo).await,
            BrowserStartupPreferences::default()
        );
        assert!(
            repo.writes().is_empty(),
            "a repository read failure must not be treated as missing preferences"
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_display_mode_migrates_unversioned_external_to_headless_once() {
        let repo = BrowserPreferenceTestRepository::with_rows(&[
            (BROWSER_DISPLAY_MODE_PREF_KEY, "\"external\""),
            ("agent.browserUse.source", "\"system\""),
        ]);

        let preferences = load_browser_startup_preferences(&repo).await;
        assert_eq!(
            preferences.display_mode, "headless",
            "unversioned external state must not keep opening an operating-system window"
        );
        assert_eq!(
            repo.writes(),
            vec![
                (
                    BROWSER_DISPLAY_MODE_PREF_KEY.to_owned(),
                    "\"headless\"".to_owned()
                ),
                (
                    BROWSER_DISPLAY_MODE_VERSION_PREF_KEY.to_owned(),
                    BROWSER_DISPLAY_MODE_POLICY_VERSION.to_owned()
                ),
            ]
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_display_mode_preserves_versioned_explicit_external() {
        let repo = BrowserPreferenceTestRepository::with_rows(&[
            (BROWSER_DISPLAY_MODE_PREF_KEY, "\"external\""),
            (
                BROWSER_DISPLAY_MODE_VERSION_PREF_KEY,
                BROWSER_DISPLAY_MODE_POLICY_VERSION,
            ),
        ]);

        let preferences = load_browser_startup_preferences(&repo).await;
        assert_eq!(preferences.display_mode, "external");
        assert!(repo.writes().is_empty());
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn fresh_install_persists_headless_display_mode() {
        let repo = BrowserPreferenceTestRepository::with_rows(&[]);

        let preferences = load_browser_startup_preferences(&repo).await;
        assert_eq!(preferences.display_mode, "headless");
        assert_eq!(
            repo.writes(),
            vec![
                (
                    BROWSER_DISPLAY_MODE_PREF_KEY.to_owned(),
                    "\"headless\"".to_owned()
                ),
                (
                    BROWSER_DISPLAY_MODE_VERSION_PREF_KEY.to_owned(),
                    BROWSER_DISPLAY_MODE_POLICY_VERSION.to_owned()
                ),
            ]
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn invalid_display_mode_is_repaired_to_headless() {
        let repo = BrowserPreferenceTestRepository::with_rows(&[
            (BROWSER_DISPLAY_MODE_PREF_KEY, "\"visible\""),
            (
                BROWSER_DISPLAY_MODE_VERSION_PREF_KEY,
                BROWSER_DISPLAY_MODE_POLICY_VERSION,
            ),
        ]);

        let preferences = load_browser_startup_preferences(&repo).await;
        assert_eq!(preferences.display_mode, "headless");
        assert_eq!(
            repo.writes(),
            vec![
                (
                    BROWSER_DISPLAY_MODE_PREF_KEY.to_owned(),
                    "\"headless\"".to_owned()
                ),
                (
                    BROWSER_DISPLAY_MODE_VERSION_PREF_KEY.to_owned(),
                    BROWSER_DISPLAY_MODE_POLICY_VERSION.to_owned()
                ),
            ],
            "malformed configuration must converge to the silent headless default"
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_inventory_lag_emits_resync_then_forwards_newest_event() {
        let (source_tx, source_rx) = tokio::sync::broadcast::channel(1);
        source_tx
            .send(nomifun_browser_platform::BrowserInventoryEvent {
                sequence: 1,
                change_kind: "lane_created".to_owned(),
                lane_id: None,
                user_id: Some("owner-a".to_owned()),
                conversation_id: None,
                at_ms: 10,
            })
            .unwrap();
        source_tx
            .send(nomifun_browser_platform::BrowserInventoryEvent {
                sequence: 2,
                change_kind: "lane_running".to_owned(),
                lane_id: None,
                user_id: Some("owner-a".to_owned()),
                conversation_id: None,
                at_ms: 20,
            })
            .unwrap();
        drop(source_tx);

        let event_bus = Arc::new(BroadcastEventBus::new(4));
        let mut user_events = event_bus.subscribe_user();
        let manager = Arc::new(WebSocketManager::new());
        let (owner_tx, mut owner_rx) = tokio::sync::mpsc::channel(4);
        let (other_tx, mut other_rx) = tokio::sync::mpsc::channel(4);
        manager.add_client("owner-a".into(), "owner-token".into(), owner_tx);
        manager.add_client("owner-b".into(), "other-token".into(), other_tx);

        let task = tokio::spawn(forward_browser_inventory_events(
            source_rx,
            event_bus,
            manager,
            Arc::from("installation-owner"),
        ));

        for receiver in [&mut owner_rx, &mut other_rx] {
            let outbound = tokio::time::timeout(Duration::from_secs(1), receiver.recv())
                .await
                .expect("resync delivery must not stall")
                .expect("resync must be delivered");
            let nomifun_realtime::WsOutbound::Text(text) = outbound else {
                panic!("expected resync text event")
            };
            let event: nomifun_api_types::WebSocketMessage<serde_json::Value> =
                serde_json::from_str(&text).unwrap();
            assert_eq!(event.name, BROWSER_INVENTORY_EVENT_NAME);
            assert_eq!(
                event.data["change_kind"],
                crate::browser_inventory_events::BROWSER_INVENTORY_RESYNC_CHANGE_KIND
            );
            assert_eq!(event.data["resync_required"], true);
            assert_eq!(event.data["skipped"], 1);
            assert!(event.data.get("sequence").is_none());
        }

        let newest = tokio::time::timeout(Duration::from_secs(1), user_events.recv())
            .await
            .expect("newest inventory event delivery must not stall")
            .expect("newest inventory event must be delivered");
        assert_eq!(newest.user_id, "owner-a");
        assert_eq!(newest.event.name, BROWSER_INVENTORY_EVENT_NAME);
        assert_eq!(newest.event.data["sequence"], 2);
        assert_eq!(newest.event.data["change_kind"], "lane_running");
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("closed source must stop the forwarder")
            .unwrap();
    }

    #[cfg(all(not(feature = "browser-use"), feature = "gateway"))]
    #[tokio::test]
    async fn default_platform_shutdown_waits_for_gateway_only() {
        let server = Arc::new(
            nomifun_gateway::GatewayMcpServer::start()
                .await
                .expect("Gateway MCP server must start for the default shutdown test"),
        );
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], server.http_port()));
        let shutdown = BrowserPlatformShutdown::gateway_only(Some(Arc::clone(&server)));

        shutdown
            .shutdown()
            .await
            .expect("default shutdown must await Gateway quiescence");
        assert!(
            tokio::net::TcpListener::bind(address).await.is_ok(),
            "Gateway listener must be closed before the shutdown barrier resolves"
        );

        // The composed authority is idempotent after a successful flight.
        shutdown
            .shutdown()
            .await
            .expect("repeating default Gateway shutdown must be a no-op");
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_shutdown_coordinator_joins_concurrent_callers_and_caches_success() {
        let (coordinator, probe, _hub) = shutdown_coordinator_fixture().await;
        probe.block_shutdown.store(true, Ordering::Release);

        let first = {
            let coordinator = coordinator.clone();
            tokio::spawn(async move { coordinator.shutdown().await })
        };
        probe.wait_for_shutdown_calls(1).await;
        let second = {
            let coordinator = coordinator.clone();
            tokio::spawn(async move { coordinator.shutdown().await })
        };
        tokio::task::yield_now().await;
        assert_eq!(probe.shutdown_calls.load(Ordering::Acquire), 1);

        probe.shutdown_release.add_permits(1);
        assert!(first.await.unwrap().is_ok());
        assert!(second.await.unwrap().is_ok());
        assert!(coordinator.shutdown().await.is_ok());
        assert_eq!(
            probe.shutdown_calls.load(Ordering::Acquire),
            1,
            "successful shutdown must be cached"
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_shutdown_waiter_timeout_does_not_cancel_real_shutdown() {
        let (coordinator, probe, _hub) = shutdown_coordinator_fixture().await;
        probe.block_shutdown.store(true, Ordering::Release);

        let timed_out = coordinator
            .shutdown_with_timeout(Duration::from_millis(20))
            .await;
        assert!(timed_out.is_err());
        probe.wait_for_shutdown_calls(1).await;

        let waiter = {
            let coordinator = coordinator.clone();
            tokio::spawn(async move { coordinator.shutdown().await })
        };
        tokio::task::yield_now().await;
        assert_eq!(
            probe.shutdown_calls.load(Ordering::Acquire),
            1,
            "a timed-out waiter must leave the original Hub shutdown flight running"
        );

        probe.shutdown_release.add_permits(1);
        assert!(waiter.await.unwrap().is_ok());
        assert!(coordinator.shutdown().await.is_ok());
        assert_eq!(probe.shutdown_calls.load(Ordering::Acquire), 1);
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_shutdown_failure_clears_flight_for_retry() {
        let (coordinator, probe, _hub) = shutdown_coordinator_fixture().await;
        probe
            .fail_shutdowns_remaining
            .store(2, Ordering::Release);

        let first = coordinator.shutdown().await;
        assert!(first.is_err());
        assert_eq!(
            probe.shutdown_calls.load(Ordering::Acquire),
            2,
            "one Hub shutdown pass retries retained Host authority before returning its first error"
        );

        assert!(coordinator.shutdown().await.is_ok());
        assert_eq!(
            probe.shutdown_calls.load(Ordering::Acquire),
            3,
            "failed flight must be cleared so retained Hub cleanup can retry"
        );
        assert!(coordinator.shutdown().await.is_ok());
        assert_eq!(probe.shutdown_calls.load(Ordering::Acquire), 3);
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_shutdown_failure_is_shared_before_a_retry_starts() {
        let (coordinator, probe, _hub) = shutdown_coordinator_fixture().await;
        probe
            .fail_shutdowns_remaining
            .store(2, Ordering::Release);
        probe.block_shutdown.store(true, Ordering::Release);

        let first = coordinator.current_or_start_flight().await;
        probe.wait_for_shutdown_calls(1).await;
        let follower = coordinator.current_or_start_flight().await;
        assert!(Arc::ptr_eq(&first, &follower));
        probe.shutdown_release.add_permits(2);

        assert!(first.wait().await.is_err());
        assert!(follower.wait().await.is_err());
        assert_eq!(
            probe.shutdown_calls.load(Ordering::Acquire),
            2,
            "followers of the failed flight must receive that failure rather than silently starting a retry"
        );

        probe.block_shutdown.store(false, Ordering::Release);
        assert!(coordinator.shutdown().await.is_ok());
        assert_eq!(probe.shutdown_calls.load(Ordering::Acquire), 3);
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_platform_shutdown_concurrent_callers_share_one_ordered_flight() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gateway =
            PlatformShutdownStepProbe::new("gateway", "gateway failure", Arc::clone(&events));
        let browser_mcp =
            PlatformShutdownStepProbe::new("browser-mcp", "browser MCP failure", Arc::clone(&events));
        let hub = PlatformShutdownStepProbe::new("hub", "hub failure", Arc::clone(&events));
        gateway.block.store(true, Ordering::Release);
        browser_mcp.block.store(true, Ordering::Release);
        hub.block.store(true, Ordering::Release);

        let shutdown =
            BrowserPlatformShutdown::from_steps(Some(gateway.step()), Some(browser_mcp.step()));
        shutdown.set_hub_step(hub.step()).await;

        let first_flight = shutdown.current_or_start_flight().await;
        gateway.wait_for_calls(1).await;
        browser_mcp.wait_for_calls(1).await;
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            0,
            "Hub shutdown must not begin while either ingress is still draining"
        );

        let follower_flight = shutdown.current_or_start_flight().await;
        assert!(
            Arc::ptr_eq(&first_flight, &follower_flight),
            "concurrent callers must join the exact same ordered shutdown flight"
        );
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);

        gateway.release_one();
        gateway.wait_for_completions(1).await;
        tokio::task::yield_now().await;
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            0,
            "one completed ingress is insufficient to start Hub shutdown"
        );

        browser_mcp.release_one();
        hub.wait_for_calls(1).await;
        let events = events
            .lock()
            .expect("platform shutdown event log poisoned")
            .clone();
        let hub_start = events
            .iter()
            .position(|event| event == "hub:start")
            .expect("Hub start event");
        for ingress_finish in ["gateway:finish", "browser-mcp:finish"] {
            assert!(
                events
                    .iter()
                    .position(|event| event == ingress_finish)
                    .is_some_and(|position| position < hub_start),
                "{ingress_finish} must precede Hub shutdown: {events:?}"
            );
        }

        hub.release_one();
        let (first_result, follower_result) =
            tokio::join!(first_flight.wait(), follower_flight.wait());
        assert!(first_result.is_ok());
        assert!(follower_result.is_ok());

        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            1,
            "successful ordered shutdown must be cached"
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_platform_shutdown_without_hub_still_stops_both_ingresses() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gateway =
            PlatformShutdownStepProbe::new("gateway", "gateway failure", Arc::clone(&events));
        let browser_mcp =
            PlatformShutdownStepProbe::new("browser-mcp", "browser MCP failure", events);
        gateway.block.store(true, Ordering::Release);
        browser_mcp.block.store(true, Ordering::Release);

        let shutdown =
            BrowserPlatformShutdown::from_steps(Some(gateway.step()), Some(browser_mcp.step()));
        let waiter = {
            let shutdown = shutdown.clone();
            tokio::spawn(async move { shutdown.shutdown().await })
        };

        gateway.wait_for_calls(1).await;
        browser_mcp.wait_for_calls(1).await;
        assert!(
            !waiter.is_finished(),
            "ingress-only shutdown must wait for both ingress cleanup flights"
        );

        gateway.release_one();
        browser_mcp.release_one();
        assert!(waiter.await.unwrap().is_ok());
        assert_eq!(gateway.completions.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.completions.load(Ordering::Acquire), 1);
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_platform_shutdown_ingress_failures_block_hub_and_retry_in_order() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gateway = PlatformShutdownStepProbe::new(
            "Gateway MCP ingress",
            "synthetic ingress error",
            Arc::clone(&events),
        );
        let browser_mcp = PlatformShutdownStepProbe::new(
            "ACP Browser MCP ingress",
            "synthetic cleanup timed out",
            Arc::clone(&events),
        );
        let hub =
            PlatformShutdownStepProbe::new("Browser Hub", "synthetic Hub error", Arc::clone(&events));
        gateway
            .fail_calls_remaining
            .store(1, Ordering::Release);
        browser_mcp
            .fail_calls_remaining
            .store(1, Ordering::Release);

        let shutdown =
            BrowserPlatformShutdown::from_steps(Some(gateway.step()), Some(browser_mcp.step()));
        shutdown.set_hub_step(hub.step()).await;

        let error = shutdown.shutdown().await.unwrap_err().to_string();
        assert!(error.contains(
            "Gateway MCP ingress shutdown failed: synthetic ingress error"
        ));
        assert!(error.contains(
            "ACP Browser MCP ingress shutdown failed: synthetic cleanup timed out"
        ));
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            0,
            "unconfirmed ingress quiescence must block Hub shutdown"
        );

        assert!(
            shutdown.shutdown().await.is_ok(),
            "a failed ordered flight must remain retryable"
        );
        assert_eq!(gateway.calls.load(Ordering::Acquire), 2);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 2);
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            1,
            "Hub shutdown may begin only after the retry confirms both ingress barriers"
        );

        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(gateway.calls.load(Ordering::Acquire), 2);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 2);
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            1,
            "the first successful retry must be cached"
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_platform_shutdown_waiter_timeout_does_not_cancel_ordered_authority() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gateway =
            PlatformShutdownStepProbe::new("gateway", "gateway failure", Arc::clone(&events));
        let browser_mcp =
            PlatformShutdownStepProbe::new("browser-mcp", "browser MCP failure", Arc::clone(&events));
        let hub = PlatformShutdownStepProbe::new("hub", "hub failure", events);
        gateway.block.store(true, Ordering::Release);
        hub.block.store(true, Ordering::Release);

        let shutdown =
            BrowserPlatformShutdown::from_steps(Some(gateway.step()), Some(browser_mcp.step()));
        shutdown.set_hub_step(hub.step()).await;

        let timed_out_waiter = {
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                tokio::time::timeout(Duration::from_millis(20), shutdown.shutdown()).await
            })
        };
        gateway.wait_for_calls(1).await;
        browser_mcp.wait_for_calls(1).await;
        assert!(
            timed_out_waiter.await.unwrap().is_err(),
            "the caller-local timeout should expire while ingress remains blocked"
        );
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            0,
            "timing out a waiter must not skip the ingress barrier"
        );

        gateway.release_one();
        hub.wait_for_calls(1).await;
        let follower = {
            let shutdown = shutdown.clone();
            tokio::spawn(async move { shutdown.shutdown().await })
        };
        tokio::task::yield_now().await;
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);
        assert_eq!(
            hub.calls.load(Ordering::Acquire),
            1,
            "a later waiter must join the original ordered authority"
        );

        hub.release_one();
        assert!(follower.await.unwrap().is_ok());
        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);
        assert_eq!(hub.calls.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn failed_browser_cleanup_keeps_database_close_barrier_closed() {
        let close_calls = AtomicUsize::new(0);

        let error = close_database_after_browser_platform_cleanup(
            Err(anyhow::anyhow!("ingress quiescence not confirmed")),
            || async {
                close_calls.fetch_add(1, Ordering::AcqRel);
            },
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("ingress quiescence not confirmed"));
        assert_eq!(
            close_calls.load(Ordering::Acquire),
            0,
            "the database must remain available for a retry while browser ingress is unconfirmed"
        );
    }

    #[tokio::test]
    async fn successful_browser_cleanup_allows_database_close_once() {
        let close_calls = AtomicUsize::new(0);

        close_database_after_browser_platform_cleanup(Ok(()), || async {
            close_calls.fetch_add(1, Ordering::AcqRel);
        })
        .await
        .unwrap();

        assert_eq!(close_calls.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn failed_browser_cleanup_can_be_retried_before_database_close() {
        let close_calls = AtomicUsize::new(0);

        assert!(
            close_database_after_browser_platform_cleanup(
                Err(anyhow::anyhow!("transient ingress failure")),
                || async {
                    close_calls.fetch_add(1, Ordering::AcqRel);
                },
            )
            .await
            .is_err()
        );
        assert_eq!(close_calls.load(Ordering::Acquire), 0);

        close_database_after_browser_platform_cleanup(Ok(()), || async {
            close_calls.fetch_add(1, Ordering::AcqRel);
        })
        .await
        .unwrap();
        assert_eq!(
            close_calls.load(Ordering::Acquire),
            1,
            "a successful retry must close the database exactly once"
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_platform_shutdown_installing_hub_reopens_ingress_only_success() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gateway =
            PlatformShutdownStepProbe::new("gateway", "gateway failure", Arc::clone(&events));
        let browser_mcp =
            PlatformShutdownStepProbe::new("browser-mcp", "browser MCP failure", events);
        let shutdown =
            BrowserPlatformShutdown::from_steps(Some(gateway.step()), Some(browser_mcp.step()));

        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);

        let (coordinator, hub_probe, _hub) = shutdown_coordinator_fixture().await;
        shutdown.set_hub_coordinator(coordinator).await;
        assert!(
            shutdown.shutdown().await.is_ok(),
            "installing a Hub after ingress-only success must reopen the ordered sequence"
        );
        assert_eq!(
            hub_probe.shutdown_calls.load(Ordering::Acquire),
            1,
            "the earlier ingress-only cached success must not permanently skip Hub shutdown"
        );
        assert_eq!(gateway.calls.load(Ordering::Acquire), 2);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 2);

        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(hub_probe.shutdown_calls.load(Ordering::Acquire), 1);
        assert_eq!(gateway.calls.load(Ordering::Acquire), 2);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 2);
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn browser_platform_shutdown_installing_browser_mcp_reopens_cached_success() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let gateway =
            PlatformShutdownStepProbe::new("gateway", "gateway failure", Arc::clone(&events));
        let browser_mcp =
            PlatformShutdownStepProbe::new("browser-mcp", "browser MCP failure", events);
        let shutdown = BrowserPlatformShutdown::from_steps(Some(gateway.step()), None);

        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(gateway.calls.load(Ordering::Acquire), 1);

        shutdown
            .set_browser_mcp_step(Some(browser_mcp.step()))
            .await;
        assert!(
            shutdown.shutdown().await.is_ok(),
            "registering Browser MCP after cached success must reopen shutdown"
        );
        assert_eq!(gateway.calls.load(Ordering::Acquire), 2);
        assert_eq!(
            browser_mcp.calls.load(Ordering::Acquire),
            1,
            "the newly registered ingress must be included in verified cleanup"
        );

        assert!(shutdown.shutdown().await.is_ok());
        assert_eq!(gateway.calls.load(Ordering::Acquire), 2);
        assert_eq!(browser_mcp.calls.load(Ordering::Acquire), 1);
    }

    #[cfg(feature = "browser-use")]
    #[test]
    fn unsafe_orphan_recovery_degrades_browser_functionality() {
        let safe = nomi_browser_engine::profile::ProfileRecoveryReport::default();
        assert!(BrowserOrphanRecoveryOutcome::from_report(&safe).is_safe());

        // Resolved markers are not failures: startup recovery that verified a
        // live owner, terminated an orphan tree, removed ephemeral profiles,
        // or cleared stable markers must keep the browser feature enabled.
        let resolved = nomi_browser_engine::profile::ProfileRecoveryReport {
            markers_scanned: 4,
            process_trees_terminated: 1,
            ephemeral_profiles_removed: 2,
            stable_markers_cleared: 1,
            live_owners_preserved: 1,
            ..Default::default()
        };
        assert!(
            BrowserOrphanRecoveryOutcome::from_report(&resolved)
                .permits_host_composition(),
            "resolved markers must not degrade browser startup"
        );

        let with_failure = nomi_browser_engine::profile::ProfileRecoveryReport {
            failures: 1,
            ..Default::default()
        };
        assert!(matches!(
            BrowserOrphanRecoveryOutcome::from_report(&with_failure),
            BrowserOrphanRecoveryOutcome::Degraded { .. }
        ));
        assert!(
            !BrowserOrphanRecoveryOutcome::from_report(&with_failure)
                .permits_host_composition()
        );

        let with_preserved_profile = nomi_browser_engine::profile::ProfileRecoveryReport {
            profiles_preserved: 1,
            ..Default::default()
        };
        assert!(matches!(
            BrowserOrphanRecoveryOutcome::from_report(&with_preserved_profile),
            BrowserOrphanRecoveryOutcome::Degraded { .. }
        ));
        assert!(
            !BrowserOrphanRecoveryOutcome::from_report(&with_preserved_profile)
                .permits_host_composition()
        );
    }

    #[cfg(feature = "browser-use")]
    #[tokio::test]
    async fn orphan_recovery_worker_join_failure_degrades_browser_functionality() {
        let join_error = tokio::spawn(async {
            panic!("synthetic orphan recovery panic");
        })
        .await
        .unwrap_err();

        let outcome = BrowserOrphanRecoveryOutcome::from_join_error(&join_error);
        assert!(!outcome.permits_host_composition());
        assert!(matches!(
            outcome,
            BrowserOrphanRecoveryOutcome::Degraded { .. }
        ));
    }

    #[cfg(feature = "browser-use")]
    #[test]
    fn persisted_identity_startup_seed_declares_cookie_only_coverage() {
        let coverage = persisted_identity_seed_coverage();
        assert_eq!(coverage.current_origin, None);
        assert_eq!(
            coverage.cookies,
            SnapshotComponentCoverage::AllOrigins
        );
        assert_eq!(
            coverage.local_storage,
            SnapshotComponentCoverage::NotIncluded
        );
        assert_eq!(
            coverage.indexed_db,
            SnapshotComponentCoverage::NotIncluded
        );
    }

    #[test]
    fn managed_web_is_an_explicit_desktop_capability() {
        assert!(!AppHostCapabilities::default().managed_search);
        assert_eq!(
            AppHostCapabilities::default().managed_extract,
            ManagedExtractMode::Disabled
        );
        assert!(AppHostCapabilities::desktop().managed_search);
        assert!(
            AppHostCapabilities::desktop().managed_extract == ManagedExtractMode::EvidenceBacked,
            "desktop default must use the evidence-backed remote extract profile"
        );
    }

    #[test]
    fn managed_fetch_mode_override_is_fail_closed() {
        assert_eq!(
            managed_extract_mode_from_override(Some("evidence-backed")),
            ManagedExtractMode::EvidenceBacked
        );
        assert_eq!(
            managed_extract_mode_from_override(Some(" EVIDENCE-BACKED ")),
            ManagedExtractMode::EvidenceBacked
        );
        assert_eq!(
            managed_extract_mode_from_override(Some("off")),
            ManagedExtractMode::Disabled
        );
        assert_eq!(
            managed_extract_mode_from_override(Some("")),
            ManagedExtractMode::Disabled
        );
        assert_eq!(
            managed_extract_mode_from_override(Some("unexpected")),
            ManagedExtractMode::Disabled
        );
        assert_eq!(
            managed_extract_mode_from_override(None),
            ManagedExtractMode::EvidenceBacked
        );
    }

    #[cfg(feature = "managed-search")]
    #[test]
    fn managed_web_binding_degrades_managed_to_ddg_then_disabled() {
        let (handle, binding, extract) = resolve_managed_web_binding(
            false,
            ManagedExtractMode::Disabled,
            |_| panic!("disabled capability must not construct managed search"),
            || panic!("disabled capability must not construct ddg fallback"),
        );
        assert!(handle.is_none());
        assert!(matches!(
            binding,
            nomifun_ai_agent::SearchProviderBinding::DefaultDdg
        ));
        assert!(matches!(
            extract,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault
        ));

        let (handle, binding, extract) = resolve_managed_web_binding(
            false,
            ManagedExtractMode::EvidenceBacked,
            |_| panic!("unsupported extract-only capability must not construct managed search"),
            || panic!("unsupported extract-only capability must not construct ddg fallback"),
        );
        assert!(handle.is_none());
        assert!(matches!(
            binding,
            nomifun_ai_agent::SearchProviderBinding::DefaultDdg
        ));
        assert!(matches!(
            extract,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault
        ));

        let (handle, binding, extract) = resolve_managed_web_binding(
            true,
            ManagedExtractMode::Disabled,
            |managed_extract| {
                nomifun_ai_agent::ManagedWebHandle::keyless_default(managed_extract)
                    .map_err(|error| error.to_string())
            },
            || panic!("successful managed factory must not call ddg fallback"),
        );
        assert!(handle.is_some());
        assert!(matches!(
            binding,
            nomifun_ai_agent::SearchProviderBinding::Provided(_)
        ));
        assert!(matches!(
            extract,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault
        ));

        let (handle, binding, extract) = resolve_managed_web_binding(
            true,
            ManagedExtractMode::EvidenceBacked,
            |managed_extract| {
                nomifun_ai_agent::ManagedWebHandle::keyless_default(managed_extract)
                    .map_err(|error| error.to_string())
            },
            || panic!("successful managed factory must not call ddg fallback"),
        );
        assert!(handle.is_some());
        assert!(matches!(
            binding,
            nomifun_ai_agent::SearchProviderBinding::Provided(_)
        ));
        assert!(matches!(
            extract,
            nomifun_ai_agent::ExtractCoordinatorBinding::Provided(_)
        ));

        let (handle, binding, extract) = resolve_managed_web_binding(
            true,
            ManagedExtractMode::Disabled,
            |_| Err("managed unavailable".to_owned()),
            || nomifun_ai_agent::ManagedWebHandle::ddg_only().map_err(|error| error.to_string()),
        );
        assert!(handle.is_some());
        assert!(matches!(
            binding,
            nomifun_ai_agent::SearchProviderBinding::Provided(_)
        ));
        assert!(matches!(
            extract,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault
        ));

        let (handle, binding, extract) = resolve_managed_web_binding(
            true,
            ManagedExtractMode::Disabled,
            |_| Err("managed unavailable".to_owned()),
            || Err("ddg unavailable".to_owned()),
        );
        assert!(handle.is_none());
        assert!(matches!(
            binding,
            nomifun_ai_agent::SearchProviderBinding::Disabled
        ));
        assert!(matches!(
            extract,
            nomifun_ai_agent::ExtractCoordinatorBinding::LocalDefault
        ));
    }

    #[cfg(feature = "managed-search")]
    #[tokio::test]
    async fn desktop_capability_constructs_managed_web_handle() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let services = AppServices::from_config_with_capabilities(
            db,
            &test_config(tmp.path()),
            AppHostCapabilities::desktop(),
        )
        .await
        .unwrap();

        assert!(
            services.managed_web.is_some(),
            "desktop capability must construct a ManagedWebHandle"
        );
        services.shutdown_managed_search().await.unwrap();
        services.database.close().await;
    }

    fn test_config(data_dir: &Path) -> AppConfig {
        AppConfig {
            data_dir: data_dir.to_path_buf(),
            work_dir: data_dir.to_path_buf(),
            ..Default::default()
        }
    }


    #[test]
    fn executable_path_preserves_valid_unicode_exactly() {
        let path = Path::new("C:/Nomi $() `%TEMP%` & Friends/nomicore.exe");
        assert_eq!(
            require_utf8_executable_path(path).unwrap(),
            path.to_str().unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_path_rejects_non_utf8_instead_of_replacing_bytes() {
        use std::os::unix::ffi::OsStringExt as _;

        let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![
            b'/', b't', b'm', b'p', b'/', b'n', b'o', b'm', b'i', 0xff,
        ]));
        assert!(require_utf8_executable_path(&path).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn executable_path_rejects_unpaired_utf16_instead_of_replacing_it() {
        use std::os::windows::ffi::OsStringExt as _;

        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&[
            b'C' as u16,
            b':' as u16,
            b'\\' as u16,
            b'n' as u16,
            b'o' as u16,
            b'm' as u16,
            b'i' as u16,
            0xd800,
        ]));
        assert!(require_utf8_executable_path(&path).is_err());
    }


    #[cfg(feature = "browser-use")]
    #[test]
    fn browser_telemetry_maps_only_real_measurements() {
        let telemetry = browser_resource_telemetry_from_measurements(
            16_000,
            7_500,
            Some(12),
            Some(2_048),
            std::collections::HashMap::from([(4_242, 2_048)]),
            Some(37.5),
        );

        assert_eq!(telemetry.total_memory_bytes, 16_000);
        assert_eq!(telemetry.available_memory_bytes, 7_500);
        assert_eq!(telemetry.logical_cpus, 12);
        assert_eq!(telemetry.chromium_rss_bytes, 2_048);
        assert_eq!(telemetry.host_rss_by_process_id.get(&4_242), Some(&2_048));
        assert!((telemetry.cpu_pressure - 0.375).abs() < f64::EPSILON);
        assert_eq!(telemetry.gpu_pressure, None);

        let unknown = browser_resource_telemetry_from_measurements(
            16_000,
            7_500,
            None,
            None,
            std::collections::HashMap::new(),
            None,
        );
        assert_eq!(unknown.logical_cpus, 0);
        assert_eq!(unknown.chromium_rss_bytes, 0);
        assert_eq!(unknown.cpu_pressure, 0.0);
        assert_eq!(unknown.gpu_pressure, None);
        assert_eq!(browser_cpu_pressure_from_percent(250.0), 1.0);
        assert_eq!(browser_cpu_pressure_from_percent(f32::NAN), 0.0);
    }

    #[cfg(feature = "browser-use")]
    #[test]
    fn browser_process_tree_rss_counts_roots_and_descendants_once() {
        let (rss, hosts) = browser_process_tree_rss(
            &[10, 20, 10],
            [
                (10, Some(1), 100),
                (11, Some(10), 50),
                (12, Some(11), 25),
                (20, Some(1), 200),
                (99, Some(1), 9_999),
            ],
        );
        assert_eq!(rss, Some(375));
        assert_eq!(hosts.get(&10), Some(&175));
        assert_eq!(hosts.get(&20), Some(&200));
        assert_eq!(
            browser_process_tree_rss(&[10], [(11, Some(10), 50)]),
            (Some(50), std::collections::HashMap::from([(10, 50)]))
        );
        assert_eq!(
            browser_process_tree_rss(&[10], [(99, Some(1), 9_999)]),
            (None, std::collections::HashMap::new())
        );
        assert_eq!(
            browser_process_tree_rss(&[], [(10, Some(1), 100)]),
            (None, std::collections::HashMap::new())
        );
    }


    #[tokio::test]
    async fn test_app_services_from_memory_db() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let retired_data = tmp.path().join("local-ai/models/retired-model");
        std::fs::create_dir_all(&retired_data).unwrap();
        std::fs::write(retired_data.join("model.bin"), b"retired").unwrap();
        let config = test_config(tmp.path());
        let services = AppServices::from_config(db, &config).await.unwrap();

        #[cfg(feature = "managed-search")]
        assert!(
            services.managed_web.is_none(),
            "headless/default composition must remain DDG-only even when the feature is unified"
        );
        assert!(!tmp.path().join("local-ai").exists());
        assert_eq!(
            services
                .agent_runtime_registry
                .reset_persisted_nomi_session(
                    &nomifun_common::ConversationId::new().into_string(),
                    nomifun_common::now_ms(),
                )
                .await
                .unwrap(),
            nomifun_ai_agent::NomiSessionResetOutcome::AlreadyAbsent,
            "product composition must configure the exact Nomi session directory used by the factory"
        );

        // JWT service should be functional
        let test_user_id = "0190f5fe-7c00-7a00-8000-000000000001";
        let token = services.jwt_service.sign(test_user_id, "testuser").unwrap();
        let payload = services.jwt_service.verify(&token).unwrap();
        assert_eq!(payload.user_id.as_str(), test_user_id);

        // The installation owner exists but has no login credential yet.
        let has_users = services.user_repo.has_users().await.unwrap();
        assert!(!has_users); // empty owner password → not counted

        services.database.close().await;
    }

    #[tokio::test]
    async fn from_config_error_closes_supplied_database() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let database_observer = db.clone();
        sqlx::query("DELETE FROM users")
            .execute(db.pool())
            .await
            .unwrap();
        let tmp = tempfile::TempDir::new().unwrap();

        let error = match AppServices::from_config(db, &test_config(tmp.path())).await {
            Ok(_) => panic!("missing installation owner must fail startup"),
            Err(error) => error,
        };

        assert!(
            error.to_string().contains("installation owner is missing"),
            "unexpected startup error: {error:#}"
        );
        assert!(
            database_observer.pool().is_closed(),
            "from_config must close the supplied database after dropping partial startup resources"
        );
    }

    #[tokio::test]
    async fn test_jwt_secret_persisted_to_db() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let config = test_config(tmp.path());
        let services = AppServices::from_config(db, &config).await.unwrap();

        // The installation owner should now have a persisted jwt_secret.
        let installation_owner = services.user_repo.get_system_user().await.unwrap();
        let jwt_secret = installation_owner.unwrap().jwt_secret;
        assert!(jwt_secret.is_some());
        assert!(!jwt_secret.unwrap().is_empty());

        services.database.close().await;
    }

    #[tokio::test]
    async fn test_app_services_uses_supplied_app_version() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let config = AppConfig {
            app_version: "9.9.9".to_string(),
            ..test_config(tmp.path())
        };
        let services = AppServices::from_config(db, &config).await.unwrap();

        assert_eq!(services.app_version, "9.9.9");

        services.database.close().await;
    }

    // -- legacy speech preference migration --

    fn legacy_speech_preference() -> serde_json::Value {
        serde_json::json!({
            "enabled": true,
            "provider": "openai",
            "model": "whisper-1",
            "language": "zh",
            "auto_send": true,
            "openai": {
                "api_key": "sk-legacy-secret",
                "base_url": "https://api.openai.com/v1",
                "model": "whisper-1"
            }
        })
    }

    #[test]
    fn rewrite_legacy_speech_preference_disables_and_strips_credentials() {
        let rewritten =
            rewrite_legacy_speech_preference(&legacy_speech_preference().to_string())
                .expect("embedded-credential config without provider_id must be rewritten");
        let rewritten: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(
            rewritten,
            serde_json::json!({
                "enabled": false,
                "provider": "openai",
                "model": "whisper-1",
                "language": "zh",
                "auto_send": true
            }),
            "non-credential fields must be preserved verbatim"
        );

        // Idempotent: the rewritten value no longer matches the legacy shape.
        assert_eq!(rewrite_legacy_speech_preference(&rewritten.to_string()), None);
    }

    #[test]
    fn rewrite_legacy_speech_preference_handles_deepgram_and_null_provider_id() {
        let value = serde_json::json!({
            "enabled": true,
            "provider": "deepgram",
            "provider_id": null,
            "deepgram": {"api_key": "dg-secret", "model": "nova-2"}
        });
        let rewritten = rewrite_legacy_speech_preference(&value.to_string())
            .expect("null provider_id counts as absent");
        let rewritten: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(rewritten["enabled"], serde_json::json!(false));
        assert!(rewritten.get("deepgram").is_none());
        assert!(rewritten.get("openai").is_none());
    }

    #[test]
    fn rewrite_legacy_speech_preference_leaves_non_legacy_values_untouched() {
        for value in [
            // Catalog mode: provider_id present (even with a stale embedded block).
            serde_json::json!({
                "enabled": true,
                "provider": "openai",
                "provider_id": "0190f5fe-7c00-7a00-8000-000000000001",
                "model": "whisper-1",
                "openai": {"api_key": "sk-stale", "model": "whisper-1"}
            })
            .to_string(),
            // Credential-less shell (frontend historically persisted empty keys).
            serde_json::json!({
                "enabled": true,
                "provider": "openai",
                "openai": {"api_key": "  ", "model": "whisper-1"}
            })
            .to_string(),
            // No embedded blocks at all.
            serde_json::json!({"enabled": false, "provider": "openai"}).to_string(),
            // Unparseable / non-object values are never touched.
            "not-json".to_string(),
            serde_json::json!(["enabled"]).to_string(),
        ] {
            assert_eq!(
                rewrite_legacy_speech_preference(&value),
                None,
                "value must be left untouched: {value}"
            );
        }
    }

    #[tokio::test]
    async fn migrate_legacy_speech_preference_rewrites_both_keys_and_is_idempotent() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let repo = SqliteClientPreferenceRepository::new(db.pool().clone());

        let legacy = legacy_speech_preference().to_string();
        let unrelated = "\"dark\"";
        repo.upsert_batch(&[
            ("tools.speechToText", legacy.as_str()),
            ("speechToText", legacy.as_str()),
            ("theme", unrelated),
        ])
        .await
        .unwrap();

        migrate_legacy_speech_preference(&repo).await;

        let read_value = |rows: &[nomifun_db::models::ClientPreference], key: &str| {
            rows.iter()
                .find(|row| row.key == key)
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("preference '{key}' must survive the migration"))
        };
        let rows = repo.get_all().await.unwrap();
        for key in ["tools.speechToText", "speechToText"] {
            let migrated: serde_json::Value =
                serde_json::from_str(&read_value(&rows, key)).unwrap();
            assert_eq!(migrated["enabled"], serde_json::json!(false), "{key}");
            assert!(migrated.get("openai").is_none(), "{key} keeps no credential");
            assert_eq!(migrated["model"], serde_json::json!("whisper-1"), "{key}");
        }
        assert_eq!(read_value(&rows, "theme"), unrelated);

        // Second boot: no-op (values byte-identical after another pass).
        migrate_legacy_speech_preference(&repo).await;
        let rows_after = repo.get_all().await.unwrap();
        for key in ["tools.speechToText", "speechToText", "theme"] {
            assert_eq!(
                read_value(&rows_after, key),
                read_value(&rows, key),
                "second migration pass must not rewrite '{key}'"
            );
        }

        db.close().await;
    }

    #[tokio::test]
    async fn migrate_legacy_speech_preference_is_a_noop_without_speech_keys() {
        let db = nomifun_db::init_database_memory().await.unwrap();
        let repo = SqliteClientPreferenceRepository::new(db.pool().clone());
        repo.upsert_batch(&[("theme", "\"light\"")]).await.unwrap();

        migrate_legacy_speech_preference(&repo).await;

        let rows = repo.get_all().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "theme");
        db.close().await;
    }
}
