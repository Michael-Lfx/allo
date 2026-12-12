//! Cloud model catalog, entitlement tier routing, 4-tier honest billing sync,
//! and automatic daily check-in orchestration owned by [`CloudSyncRuntime`].

mod billing;
mod catalog;
mod panel_sync;
mod turn_usage_store;
mod turn_usage_sync;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Datelike;
use flowy_agent::{CatalogModel, LlmConfig, Model, Plan};
use flowy_auth::AuthClient;
use flowy_studio::{
    AutoCheckinState, BillingMode, BoardCreditsSnapshot, CheckinDayEntry,
    ConsumptionDim, ConsumptionSeries, CreditsViewState, LedgerSnapshot,
    ModelCallsSnapshot, RemoteLoadState, TierView, TurnCreditsUsage,
    TurnUsageSyncItem, UsageByTypeSnapshot,
};
use gpui::{Context, EventEmitter, Task};

pub(in crate::app) use catalog::{
    CatalogRefreshInput, CatalogSelectionInput, billing_token,
    detect_billing_mode, disconnected_config,
};
#[cfg(test)]
pub(in crate::app) use catalog::{
    billing_token_with_origin, catalog_refresh_allowed,
    detect_billing_mode_with_origin,
};
pub(in crate::app) use panel_sync::{
    CloudSyncHostFollowUp, CloudSyncPanelHost, apply_cloud_sync_event_to_panel,
};
use turn_usage_store::{
    LoadedTurnUsage, TurnUsageStore, turn_usage_partition_key,
};

use crate::session::Session;

const BOARD_PAGE_SIZE: u32 = 20;

/// Narrow host snapshot passed into billing sync, credits, check-in, board,
/// and per-turn usage entrypoints.
#[derive(Clone, Copy)]
pub(in crate::app) struct BillingContext<'a> {
    pub(in crate::app) session: Option<&'a Session>,
    pub(in crate::app) active_llm: Option<&'a LlmConfig>,
    pub(in crate::app) current_credits: &'a CreditsViewState,
    pub(in crate::app) current_board_credits: &'a BoardCreditsSnapshot,
}

/// Mapped monthly check-in attendance records ready to apply to UI state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct CheckinRecordsOutcome {
    pub(in crate::app) month: String,
    pub(in crate::app) total_check_in_days: i64,
    pub(in crate::app) entries: Vec<CheckinDayEntry>,
}

/// Mapped Progress Board billing fetch payload ready to merge into UI state
/// without leaking `flowy_auth` error types into events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct BoardCreditsOutcome {
    pub(in crate::app) balance: Option<CreditsViewState>,
    pub(in crate::app) consumption: Option<ConsumptionSeries>,
    pub(in crate::app) usage_by_type: Option<UsageByTypeSnapshot>,
    pub(in crate::app) checkin_records: Option<CheckinRecordsOutcome>,
    pub(in crate::app) ledger: Option<LedgerSnapshot>,
    pub(in crate::app) model_calls: Option<ModelCallsSnapshot>,
}

/// Terminal result for one `/credits/usageByTurn` lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum TurnUsageFetchOutcome {
    Provisional(TurnCreditsUsage),
    Settled(TurnCreditsUsage),
    Failed,
}

#[derive(Clone, Debug)]
struct QueuedTurnUsageJob {
    item: TurnUsageSyncItem,
    is_delayed_recheck: bool,
}

#[derive(Clone, Debug, Default)]
struct InFlightTurnUsageMeta {
    started_while_active: bool,
    expected_min_calls: usize,
    is_aborted_or_errored: bool,
    is_delayed_recheck: bool,
    needs_settled_followup: bool,
}

#[cfg(test)]
type TurnUsageTestFetcher = std::sync::Arc<
    dyn Fn(&str, &str) -> Result<TurnCreditsUsage, String> + Send + Sync,
>;

/// Host side effects emitted by [`CloudSyncRuntime`] for catalog, tier,
/// balance, check-in, Progress Board, and per-turn billing transitions.
#[derive(Clone, Debug)]
pub(in crate::app) enum CloudSyncEvent {
    AuthRequired {
        generation: u64,
        expected_token: String,
    },
    Notice(&'static str),
    CatalogRefreshStarted {
        account_changed: bool,
    },
    CatalogLoaded {
        generation: u64,
        expected_token: String,
        effective_tier: u8,
        plan: Plan,
        models: Vec<CatalogModel>,
        model_account: String,
    },
    CatalogRefreshFailed {
        generation: u64,
        expected_token: String,
        keep_ready: bool,
        notice: &'static str,
    },
    PublishTiers {
        views: Vec<TierView>,
        plan: Plan,
        model: Model,
    },
    TierApplied {
        tier: Model,
        model_id: String,
        views: Vec<TierView>,
        plan: Plan,
    },
    TierApplyFailed {
        notice: &'static str,
        views: Vec<TierView>,
        plan: Plan,
        model: Model,
    },
    BillingModeSynced {
        mode: BillingMode,
        mode_changed: bool,
        clear_credits: bool,
        will_hydrate_turn_usage: bool,
    },
    CreditsCleared,
    CreditsLoading,
    CreditsFetched {
        generation: u64,
        expected_token: String,
        balance: Option<CreditsViewState>,
    },
    CheckinStarted,
    CheckinFinished {
        generation: u64,
        expected_token: String,
        state: AutoCheckinState,
        balance: Option<CreditsViewState>,
        granted_fresh: bool,
    },
    BoardCreditsLoading {
        dim: ConsumptionDim,
        month: String,
    },
    BoardCreditsFetched {
        generation: u64,
        expected_token: String,
        dim: ConsumptionDim,
        outcome: Box<BoardCreditsOutcome>,
    },
    TurnUsageHydrated {
        generation: u64,
        partition_key: String,
        entries: Arc<[TurnCreditsUsage]>,
    },
    TurnUsageLoading {
        generation: u64,
        partition_key: String,
        turn_id: String,
    },
    TurnUsageFetched {
        generation: u64,
        partition_key: String,
        turn_id: String,
        outcome: TurnUsageFetchOutcome,
    },
    PollCreditsRequested,
}

/// Standalone GPUI entity owning cloud catalog, entitlement tier, billing sync,
/// daily check-in, Progress Board bundle, and per-turn usage worker lifecycles.
#[derive(Default)]
pub(in crate::app) struct CloudSyncRuntime {
    turn_usage_store: TurnUsageStore,
    catalog_task: Option<Task<()>>,
    catalog_generation: u64,
    catalog_loading: bool,
    /// Highest unexpired plan tier from the cloud catalog (`effectiveModelTier`).
    effective_tier: u8,
    applied_tier: Option<Model>,
    credits_task: Option<Task<()>>,
    credits_generation: u64,
    credits_poll: Option<Task<()>>,
    board_credits_task: Option<Task<()>>,
    board_credits_generation: u64,
    board_credits_dim: ConsumptionDim,
    checkin_task: Option<Task<()>>,
    checkin_generation: u64,
    checkin_completed_day: Option<(i32, u32, u32)>,
    turn_usage_generation: u64,
    active_turn_usage_partition: Option<String>,
    persisted_turn_usage: Option<LoadedTurnUsage>,
    turn_usage_store_dirty: bool,
    turn_usage_save_seq: u64,
    turn_usage_flush_timer: Option<Task<()>>,
    turn_usage_flush_task: Option<Task<()>>,
    turn_usage_last_token: Option<String>,
    turn_usage_foreground_queue: VecDeque<QueuedTurnUsageJob>,
    turn_usage_background_queue: VecDeque<QueuedTurnUsageJob>,
    turn_usage_tasks: HashMap<String, Task<()>>,
    turn_usage_in_flight_meta: HashMap<String, InFlightTurnUsageMeta>,
    turn_usage_delayed_tasks: HashMap<String, Task<()>>,
    turn_usage_delayed_attempted: HashSet<String>,
    #[cfg(test)]
    turn_usage_fetcher: Option<TurnUsageTestFetcher>,
    #[cfg(test)]
    turn_usage_delayed_recheck: Option<Duration>,
    #[cfg(test)]
    auth_client_override: Option<AuthClient>,
    /// Collects events produced synchronously during a host entrypoint call so
    /// the host can apply them in the same turn while async completions use
    /// `EventEmitter` directly.
    sync_event_sink: Option<Vec<CloudSyncEvent>>,
}

impl Drop for CloudSyncRuntime {
    fn drop(&mut self) {
        self.flush_turn_usage_store_sync();
    }
}

impl EventEmitter<CloudSyncEvent> for CloudSyncRuntime {}

impl fmt::Debug for CloudSyncRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudSyncRuntime")
            .field("catalog_generation", &self.catalog_generation)
            .field("catalog_loading", &self.catalog_loading)
            .field("effective_tier", &self.effective_tier)
            .field("applied_tier", &self.applied_tier)
            .field("credits_generation", &self.credits_generation)
            .field("board_credits_generation", &self.board_credits_generation)
            .field("board_credits_dim", &self.board_credits_dim)
            .field("checkin_generation", &self.checkin_generation)
            .field("checkin_completed_day", &self.checkin_completed_day)
            .field("turn_usage_generation", &self.turn_usage_generation)
            .field("turn_usage_tasks_len", &self.turn_usage_tasks.len())
            .finish_non_exhaustive()
    }
}

impl CloudSyncRuntime {
    pub(in crate::app) fn new(store_root: PathBuf) -> Self {
        let mut rt = Self::default();
        rt.turn_usage_store = TurnUsageStore::new(store_root);
        rt
    }

    /// Cancels in-flight account-scoped tasks, advances all staleness
    /// generations, and clears cached entitlement/check-in state on sign-out.
    /// Keeps `credits_poll` alive; the task cancels automatically when the
    /// entity drops.
    pub(in crate::app) fn reset(&mut self, cx: &mut Context<'_, Self>) {
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        self.catalog_task = None;
        self.catalog_loading = false;
        self.effective_tier = 0;
        self.applied_tier = None;
        self.board_credits_dim = ConsumptionDim::Day;
        self.cancel_billing_requests();
        cx.notify();
    }

    /// Reconciles billing mode with the active auth session and LLM config,
    /// canceling in-flight billing tasks whenever the billing tier changes.
    pub(in crate::app) fn sync_billing_mode(
        &mut self,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> (BillingMode, Vec<CloudSyncEvent>) {
        let ((mode, _changed), events) =
            self.with_sync_events(|rt| rt.sync_billing_mode_inner(ctx, cx));
        (mode, events)
    }

    /// Runs a balance refresh only when the current billing mode supports it.
    pub(in crate::app) fn poll_credits_if_capable(
        &mut self,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<CloudSyncEvent> {
        if !detect_billing_mode(ctx.session, ctx.active_llm).supports_balance()
        {
            return Vec::new();
        }
        self.refresh_credits(ctx, cx)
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
                    .update(cx, |_rt, cx| {
                        cx.emit(CloudSyncEvent::PollCreditsRequested);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(in crate::app) const fn effective_tier(&self) -> u8 {
        self.effective_tier
    }

    pub(in crate::app) const fn applied_tier(&self) -> Option<Model> {
        self.applied_tier
    }

    pub(in crate::app) const fn catalog_loading(&self) -> bool {
        self.catalog_loading
    }

    pub(in crate::app) const fn board_credits_dim(&self) -> ConsumptionDim {
        self.board_credits_dim
    }

    pub(in crate::app) const fn catalog_generation(&self) -> u64 {
        self.catalog_generation
    }

    pub(in crate::app) const fn credits_generation(&self) -> u64 {
        self.credits_generation
    }

    pub(in crate::app) const fn board_credits_generation(&self) -> u64 {
        self.board_credits_generation
    }

    pub(in crate::app) const fn checkin_generation(&self) -> u64 {
        self.checkin_generation
    }

    pub(in crate::app) const fn turn_usage_generation(&self) -> u64 {
        self.turn_usage_generation
    }

    pub(in crate::app) fn active_turn_usage_partition(&self) -> Option<&str> {
        self.active_turn_usage_partition.as_deref()
    }

    pub(in crate::app) const fn checkin_completed_day(
        &self,
    ) -> Option<(i32, u32, u32)> {
        self.checkin_completed_day
    }

    /// Commits the authoritative entitlement tier only after host generation
    /// and session-token staleness fencing passes.
    const fn commit_catalog_loaded(&mut self, effective_tier: u8) {
        self.effective_tier = effective_tier;
    }

    /// Records daily check-in completion only after host mode, generation, and
    /// billing-token staleness fencing passes.
    fn mark_checkin_completed_today(&mut self) {
        self.checkin_completed_day = Some(current_local_day_key());
    }

    #[cfg_attr(
        not(test),
        expect(
            clippy::unused_self,
            reason = "reads test auth_client_override under cfg(test)"
        )
    )]
    fn auth_client(&self) -> AuthClient {
        #[cfg(test)]
        if let Some(client) = &self.auth_client_override {
            return client.clone();
        }
        AuthClient::from_env()
    }

    #[cfg(test)]
    fn set_auth_client(&mut self, client: AuthClient) {
        self.auth_client_override = Some(client);
    }

    #[cfg(test)]
    pub(in crate::app) const fn set_effective_tier(&mut self, tier: u8) {
        self.effective_tier = tier;
    }

    #[cfg(test)]
    pub(in crate::app) const fn set_checkin_completed_day(
        &mut self,
        day: Option<(i32, u32, u32)>,
    ) {
        self.checkin_completed_day = day;
    }

    #[cfg(test)]
    pub(in crate::app) const fn has_catalog_task(&self) -> bool {
        self.catalog_task.is_some()
    }

    #[cfg(test)]
    pub(in crate::app) const fn has_credits_task(&self) -> bool {
        self.credits_task.is_some()
    }

    #[cfg(test)]
    pub(in crate::app) const fn has_board_credits_task(&self) -> bool {
        self.board_credits_task.is_some()
    }

    #[cfg(test)]
    pub(in crate::app) const fn has_checkin_task(&self) -> bool {
        self.checkin_task.is_some()
    }

    #[cfg(test)]
    pub(in crate::app) fn has_turn_usage_task(&self, turn_id: &str) -> bool {
        self.turn_usage_tasks.contains_key(turn_id)
    }

    #[cfg(test)]
    pub(in crate::app) fn set_test_turn_usage_fetcher(
        &mut self,
        fetcher: TurnUsageTestFetcher,
        delayed_recheck: Duration,
    ) {
        self.turn_usage_fetcher = Some(fetcher);
        self.turn_usage_delayed_recheck = Some(delayed_recheck);
    }

    fn cancel_billing_requests(&mut self) {
        self.flush_turn_usage_store_sync();
        self.credits_generation = self.credits_generation.wrapping_add(1);
        self.credits_task = None;
        self.board_credits_generation =
            self.board_credits_generation.wrapping_add(1);
        self.board_credits_task = None;
        self.checkin_generation = self.checkin_generation.wrapping_add(1);
        self.checkin_task = None;
        self.checkin_completed_day = None;
        self.turn_usage_generation = self.turn_usage_generation.wrapping_add(1);
        self.turn_usage_tasks.clear();
        self.turn_usage_in_flight_meta.clear();
        self.turn_usage_foreground_queue.clear();
        self.turn_usage_background_queue.clear();
        self.turn_usage_delayed_tasks.clear();
        self.turn_usage_delayed_attempted.clear();
        self.turn_usage_flush_timer = None;
        self.turn_usage_flush_task = None;
        self.turn_usage_store_dirty = false;
        self.turn_usage_last_token = None;
        self.active_turn_usage_partition = None;
        self.persisted_turn_usage = None;
    }

    fn sync_billing_mode_inner(
        &mut self,
        ctx: &BillingContext<'_>,
        cx: &mut Context<'_, Self>,
    ) -> (BillingMode, bool) {
        let mode = detect_billing_mode(ctx.session, ctx.active_llm);
        let next_partition = if mode.supports_full_billing() {
            ctx.session.map(|session| {
                let base_url =
                    AuthClient::from_env().config().effective_base_url();
                turn_usage_partition_key(
                    session.user_id,
                    &session.email,
                    &base_url,
                )
            })
        } else {
            None
        };
        let mode_changed = ctx.current_board_credits.billing_mode != mode;
        let partition_changed =
            self.active_turn_usage_partition != next_partition;
        let reset_board = mode_changed || partition_changed;
        let clear_credits = !mode.supports_balance()
            && *ctx.current_credits != CreditsViewState::Unavailable;
        if reset_board {
            self.cancel_billing_requests();
        }
        // Keep the queued-backlog JWT token fresh whenever billing syncs under
        // `FlowyCloudJwt` so draining queues pick up rotated tokens promptly.
        if mode.supports_full_billing() {
            self.turn_usage_last_token =
                billing_token(ctx.session, ctx.active_llm);
        }
        let hydrated =
            if reset_board && let Some(partition_key) = next_partition {
                let loaded = self
                    .turn_usage_store
                    .load(&partition_key, flowy_studio::ports::now_epoch_ms());
                let entries: Arc<[TurnCreditsUsage]> =
                    loaded.turns.values().cloned().collect();
                self.active_turn_usage_partition = Some(partition_key.clone());
                self.persisted_turn_usage = Some(loaded);
                (!entries.is_empty()).then_some((partition_key, entries))
            } else {
                None
            };
        if reset_board || clear_credits {
            self.emit_or_collect(
                CloudSyncEvent::BillingModeSynced {
                    mode: mode.clone(),
                    mode_changed: reset_board,
                    clear_credits,
                    will_hydrate_turn_usage: hydrated.is_some(),
                },
                cx,
            );
        }
        if let Some((partition_key, entries)) = hydrated {
            self.emit_or_collect(
                CloudSyncEvent::TurnUsageHydrated {
                    generation: self.turn_usage_generation,
                    partition_key,
                    entries,
                },
                cx,
            );
        }
        (mode, reset_board)
    }

    fn with_sync_events<R>(
        &mut self,
        f: impl FnOnce(&mut Self) -> R,
    ) -> (R, Vec<CloudSyncEvent>) {
        let is_outer = self.sync_event_sink.is_none();
        if is_outer {
            self.sync_event_sink = Some(Vec::new());
        }
        let result = f(self);
        let events = if is_outer {
            self.sync_event_sink.take().unwrap_or_default()
        } else {
            Vec::new()
        };
        (result, events)
    }

    fn emit_or_collect(
        &mut self,
        event: CloudSyncEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(sink) = self.sync_event_sink.as_mut() {
            sink.push(event);
        } else {
            cx.emit(event);
        }
    }
}

/// Current local calendar year-month string (`YYYY-MM`) for check-in queries.
pub(in crate::app) fn current_local_year_month() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}

#[cfg(test)]
thread_local! {
    static PINNED_LOCAL_DAY_KEY: std::cell::Cell<Option<(i32, u32, u32)>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(in crate::app) struct LocalDayKeyGuard(Option<(i32, u32, u32)>);

#[cfg(test)]
impl Drop for LocalDayKeyGuard {
    fn drop(&mut self) {
        let prev = self.0;
        PINNED_LOCAL_DAY_KEY.with(|slot| slot.set(prev));
    }
}

/// Pins `current_local_day_key()` on the current test thread so midnight
/// `00:00:00` rollovers cannot flake daily check-in dedupe assertions.
#[cfg(test)]
pub(in crate::app) fn pin_local_day_key_for_test(
    day: (i32, u32, u32),
) -> LocalDayKeyGuard {
    let prev = PINNED_LOCAL_DAY_KEY.with(|slot| slot.replace(Some(day)));
    LocalDayKeyGuard(prev)
}

/// Current local calendar day key `(year, month, day)` for check-in dedupe.
pub(in crate::app) fn current_local_day_key() -> (i32, u32, u32) {
    #[cfg(test)]
    if let Some(pinned) = PINNED_LOCAL_DAY_KEY.with(std::cell::Cell::get) {
        return pinned;
    }
    let now = chrono::Local::now();
    (now.year(), now.month(), now.day())
}

/// Staleness guard shared by all async cloud billing refreshes.
pub(in crate::app) fn should_apply_billing_update(
    expected_generation: u64,
    current_generation: u64,
    expected_token: &str,
    current_token: Option<&str>,
) -> bool {
    expected_generation == current_generation
        && current_token == Some(expected_token)
}

/// Single-flight and capability gate for automatic daily check-in (`FlowyCloudJwt` ONLY).
pub(in crate::app) const fn auto_checkin_allowed(
    mode: &BillingMode,
    state: &AutoCheckinState,
    completed_day: Option<(i32, u32, u32)>,
    today: (i32, u32, u32),
    force_retry: bool,
) -> bool {
    if !mode.supports_auto_checkin()
        || matches!(state, AutoCheckinState::InFlight)
    {
        return false;
    }
    if !force_retry
        && matches!(state, AutoCheckinState::Completed { .. })
        && matches!(completed_day, Some(day) if day.0 == today.0 && day.1 == today.1 && day.2 == today.2)
    {
        return false;
    }
    true
}

/// Maps the cloud's signed balance onto the display state (negative clamps to 0).
pub(in crate::app) fn credits_state_from_balance(
    balance: i64,
) -> CreditsViewState {
    let total = u64::try_from(balance.max(0)).unwrap_or(u64::MAX);
    CreditsViewState::Ready {
        total,
        free: None,
        daily: None,
    }
}

/// Resolves a fetched balance against the currently displayed balance.
/// Keeps a confirmed `Ready` balance across a single transient poll failure.
pub(in crate::app) const fn resolve_credits_update(
    current: &CreditsViewState,
    fetched: Option<CreditsViewState>,
) -> Option<CreditsViewState> {
    match fetched {
        Some(next) => Some(next),
        None if matches!(current, CreditsViewState::Ready { .. }) => None,
        None => Some(CreditsViewState::Error),
    }
}

fn apply_remote_option<T: Clone>(
    slot: &mut RemoteLoadState<T>,
    value: Option<&T>,
) {
    if let Some(value) = value {
        *slot = RemoteLoadState::Ready(value.clone());
    } else if !slot.is_ready() {
        *slot = RemoteLoadState::Error;
    }
}

/// Prepares `snap` for a new Progress Board fetch, clearing preempted loading
/// dimensions so switching tabs never leaves a stale spinner.
pub(in crate::app) fn prepare_board_credits_loading(
    snap: &mut BoardCreditsSnapshot,
    dim: ConsumptionDim,
    month: &str,
) {
    for other_dim in [
        ConsumptionDim::Day,
        ConsumptionDim::Week,
        ConsumptionDim::Month,
    ] {
        if other_dim != dim
            && matches!(
                snap.consumption_for(other_dim),
                RemoteLoadState::Loading
            )
        {
            snap.set_consumption(other_dim, RemoteLoadState::Idle);
        }
    }
    if matches!(
        snap.balance,
        CreditsViewState::Unavailable | CreditsViewState::Error
    ) {
        snap.balance = CreditsViewState::Loading;
    }
    if !snap.consumption_for(dim).is_ready() {
        snap.set_consumption(dim, RemoteLoadState::Loading);
    }
    if !snap.usage_by_type.is_ready() {
        snap.usage_by_type = RemoteLoadState::Loading;
    }
    if snap.checkin_month != month || !snap.checkin_days.is_ready() {
        month.clone_into(&mut snap.checkin_month);
        snap.checkin_days = RemoteLoadState::Loading;
    }
    if !snap.ledger.is_ready() {
        snap.ledger = RemoteLoadState::Loading;
    }
    if !snap.model_calls.is_ready() {
        snap.model_calls = RemoteLoadState::Loading;
    }
}

/// Applies one mapped [`BoardCreditsOutcome`] into the host's balance display
/// state and Progress Board snapshot without wiping confirmed data on errors.
pub(in crate::app) fn apply_board_credits_outcome(
    panel_credits: &mut CreditsViewState,
    snap: &mut BoardCreditsSnapshot,
    dim: ConsumptionDim,
    outcome: &BoardCreditsOutcome,
) {
    if let Some(state) = &outcome.balance {
        *panel_credits = state.clone();
        snap.balance = state.clone();
    } else if matches!(panel_credits, CreditsViewState::Ready { .. }) {
        snap.balance = panel_credits.clone();
    } else if matches!(snap.balance, CreditsViewState::Ready { .. }) {
        *panel_credits = snap.balance.clone();
    } else {
        *panel_credits = CreditsViewState::Error;
        snap.balance = CreditsViewState::Error;
    }

    let mut consumption_slot = snap.consumption_for(dim).clone();
    apply_remote_option(&mut consumption_slot, outcome.consumption.as_ref());
    snap.set_consumption(dim, consumption_slot);
    apply_remote_option(
        &mut snap.usage_by_type,
        outcome.usage_by_type.as_ref(),
    );

    if let Some(records) = &outcome.checkin_records {
        snap.checkin_month.clone_from(&records.month);
        snap.total_checkin_days = Some(records.total_check_in_days);
        snap.checkin_days = RemoteLoadState::Ready(records.entries.clone());
    } else if !snap.checkin_days.is_ready() {
        snap.checkin_days = RemoteLoadState::Error;
    }

    apply_remote_option(&mut snap.ledger, outcome.ledger.as_ref());
    apply_remote_option(&mut snap.model_calls, outcome.model_calls.as_ref());
}
