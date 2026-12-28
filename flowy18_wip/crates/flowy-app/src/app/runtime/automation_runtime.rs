//! Standalone GPUI entity owning the automation store, worker, service,
//! polling loop, and UI action dispatch behind the automation page and worker
//! tools. The host synchronizes notifications when runs change.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use flowy_agent::{AgentHandle, automation_context_scope_key};
use flowy_automation::{
    Automation, AutomationId, AutomationService, AutomationStore, Run,
    RunExecutor, ServiceError, Worker, WorkerConfig, now_ms,
};
use flowy_studio::{
    AutomationPage, AutomationUiAction, AutomationView, ConversationAutomation,
};
use gpui::{Context, EventEmitter, Task};

/// Keep the pre-partition database untouched. Its rows carry no account
/// identity, so neither a first login nor a timestamp can claim its results.
pub(in crate::app) fn automation_store_path(
    root: &Path,
    account_key: Option<&str>,
) -> PathBuf {
    let key = account_key.unwrap_or("signed-out");
    root.join("automation")
        .join(key)
        .join("automations.sqlite3")
}

/// Finished runs kept per automation.
const KEEP_RUNS: usize = 20;
const REFRESH: Duration = Duration::from_millis(500);

/// Host side effects emitted by [`AutomationRuntime`] for polling updates and
/// UI action outcomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum AutomationRuntimeEvent {
    PageUpdated(Option<AutomationPage>),
    ConversationAutomationsUpdated(Vec<ConversationAutomation>),
    /// Background 500ms refresh tick emitted by the polling loop.
    PollTick,
    /// Signals that finished automation runs should be synced into notifications.
    RunsChanged,
    Notice(&'static str),
    OpenConversation(String),
    OpenAutomationsPopover {
        session_id: String,
        target: Option<AutomationId>,
    },
    CloseEditor,
}

/// Standalone GPUI entity owning automation persistence, background scheduling
/// worker, view/feedback state, and periodic polling.
pub(in crate::app) struct AutomationRuntime {
    service: Option<Arc<AutomationService>>,
    account_key: Option<String>,
    agent: Option<AgentHandle>,
    view: AutomationView,
    feedback: Option<&'static str>,
    startup_notice: Option<&'static str>,
    poll_task: Option<Task<()>>,
    generation: u64,
    store_root: PathBuf,
}

impl EventEmitter<AutomationRuntimeEvent> for AutomationRuntime {}

impl fmt::Debug for AutomationRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutomationRuntime")
            .field("running", &self.service.is_some())
            .field("view", &self.view)
            .field("feedback", &self.feedback)
            .field("generation", &self.generation)
            .field("runs_rev", &self.runs_rev())
            .finish_non_exhaustive()
    }
}

impl AutomationRuntime {
    #[must_use]
    pub(in crate::app) const fn new(store_root: PathBuf) -> Self {
        Self {
            service: None,
            account_key: None,
            agent: None,
            view: AutomationView::List,
            feedback: None,
            startup_notice: None,
            poll_task: None,
            generation: 0,
            store_root,
        }
    }

    /// Opens the SQLite automation store, marks interrupted runs from prior
    /// exits, delivers any undelivered interrupted run cards without rerunning,
    /// starts the scheduling worker, attaches the service to `agent`, and
    /// begins periodic refresh polling.
    pub(in crate::app) fn start(
        &mut self,
        agent: &AgentHandle,
        account_key: Option<&str>,
        signed_in: bool,
        cx: &Context<'_, Self>,
    ) {
        // Detach the previous worker before any fallible operation. A failed
        // account switch must never leave the old service attached.
        self.stop();
        if signed_in && account_key.is_none() {
            self.startup_notice = Some("auto.identity_pending");
            return;
        }
        if account_key.is_some_and(|key| {
            key.len() != 16 || !key.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            return;
        }
        let path = automation_store_path(&self.store_root, account_key);
        if crate::disk::path_is_link_or_reparse(
            &self.store_root.join("automation"),
        ) || path
            .parent()
            .is_some_and(crate::disk::path_is_link_or_reparse)
            || crate::disk::path_is_link_or_reparse(&path)
        {
            tracing::warn!("unsafe automation store path");
            return;
        }
        let store = match AutomationStore::open(&path) {
            Ok(store) => Arc::new(store),
            Err(error) => {
                tracing::warn!(%error, "automation store unavailable");
                return;
            }
        };
        if let Some(key) = agent.automation_executor().account_key()
            && store.bind_host(&key).is_err()
        {
            return;
        }
        if signed_in {
            self.startup_notice =
                match flowy_automation::store::migrate_legacy_store(
                    &self.store_root.join("automation"),
                ) {
                    Ok(true) => Some("auto.legacy_archive"),
                    Ok(false) => None,
                    Err(error) => {
                        tracing::warn!(%error, "could not archive unassigned automations");
                        Some("auto.load_error")
                    }
                };
        }
        let interrupted = match store.mark_running_interrupted(now_ms()) {
            Ok(runs) => runs,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "could not mark running automations interrupted"
                );
                Vec::new()
            }
        };
        if let Err(error) = store.prune_with_inbox(
            KEEP_RUNS,
            crate::notifications::MAX_NOTIFICATION_ITEMS,
        ) {
            tracing::warn!(%error, "could not prune automation runs");
        }
        let executor = agent.automation_executor();
        let runtime = agent.runtime_handle();
        let worker = Worker::start(
            Arc::clone(&store),
            executor,
            WorkerConfig::default(),
            runtime.clone(),
        );
        let pending_deliveries =
            collect_interrupted_deliveries(&store, interrupted);
        let service =
            Arc::new(AutomationService::new(Arc::clone(&store), worker));
        let mut show_upgrade_notice =
            match service.require_write_review_on_upgrade() {
                Ok(changed) => changed,
                Err(error) => {
                    tracing::warn!(%error,"cannot verify legacy grants");
                    return;
                }
            };
        self.account_key = account_key.map(str::to_owned);
        self.agent = Some(agent.clone());
        service.set_signed_in(account_key.is_some());
        agent.set_automation_service(Some(Arc::clone(&service)));
        if account_key.is_some() && !pending_deliveries.is_empty() {
            let executor_for_delivery = agent.automation_executor();
            runtime.spawn(async move {
                deliver_interrupted_runs(
                    store,
                    executor_for_delivery,
                    pending_deliveries,
                )
                .await;
            });
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.service = Some(service);
        self.poll_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                let keep_polling = weak
                    .update(cx, |rt, cx| {
                        if rt.generation != generation {
                            return false;
                        }
                        if std::mem::take(&mut show_upgrade_notice) {
                            cx.emit(AutomationRuntimeEvent::Notice(
                                "auto.upgrade_review",
                            ));
                        }
                        cx.emit(AutomationRuntimeEvent::PollTick);
                        true
                    })
                    .unwrap_or(false);
                if !keep_polling {
                    break;
                }
            }
        }));
    }

    /// Compare the host identity with the service that actually opened the
    /// account file, even while an authentication event is pending.
    pub(in crate::app) fn service_for_account(
        &self,
        account_key: Option<&str>,
    ) -> Option<&Arc<AutomationService>> {
        if self.account_key.as_deref()? != account_key? {
            return None;
        }
        self.service()
    }

    /// Cancels in-flight runs and durably pauses all enabled automations on
    /// sign-out or account/service switch so re-signing in (including
    /// `A -> B -> A`) NEVER auto-revives prior automations.
    pub(in crate::app) fn pause_all_for_service_switch(&mut self) {
        self.set_view(AutomationView::List);
        let Some(service) = &self.service else {
            return;
        };
        if let Some(agent) = &self.agent {
            agent.set_automation_service(None);
        }
        // A detached window must never invalidate a later grant from a peer.
        if self.account_key.take().is_none() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.poll_task = None;
        self.startup_notice = None;
        service.set_signed_in(false);
        if let Err(error) = service.invalidate_account() {
            tracing::warn!(%error, "could not revoke automations on service switch");
        }
    }

    /// Stops scheduled runs, cancels in-flight runs, and drops the worker and
    /// refresh task before agent shutdown flushes session state.
    pub(in crate::app) fn stop(&mut self) {
        self.set_view(AutomationView::List);
        self.account_key = None;
        self.startup_notice = None;
        if let Some(service) = &self.service {
            service.set_signed_in(false);
        }
        if let Some(agent) = self.agent.take() {
            agent.set_automation_service(None);
        }
        self.generation = self.generation.wrapping_add(1);
        self.poll_task = None;
        self.service = None;
    }

    /// A deleted conversation takes its automations with it.
    pub(in crate::app) fn delete_conversation_automations(
        &self,
        conversation: &str,
    ) {
        if let Some(service) = &self.service
            && let Err(error) = service.delete_conversation(conversation)
        {
            tracing::warn!(%error, "could not delete conversation automations");
        }
    }

    /// The open conversation's scheduled tasks, for the chat top bar.
    #[must_use]
    fn conversation_automations(
        &self,
        conversation: Option<&str>,
        active_scope_key: Option<&str>,
    ) -> Vec<ConversationAutomation> {
        let Some(service) = &self.service else {
            return Vec::new();
        };
        let Some(conversation) = conversation else {
            return Vec::new();
        };
        let Some(active_scope_key) = active_scope_key else {
            return Vec::new();
        };
        service
            .list_for(conversation)
            .unwrap_or_default()
            .into_iter()
            .filter(|automation| {
                (automation.owner_key.is_none() || service.owns(automation))
                    && automation_context_scope_key(automation).as_deref()
                        == Some(active_scope_key)
            })
            .map(|automation| {
                let last_run = service
                    .history(automation.id, 1)
                    .ok()
                    .and_then(|runs| runs.into_iter().next());
                ConversationAutomation {
                    review: service.review(&automation),
                    automation,
                    last_run,
                }
            })
            .collect()
    }

    /// How many scheduled tasks a conversation owns, for the delete
    /// confirmation.
    #[must_use]
    pub(in crate::app) fn conversation_automation_count(
        &self,
        conversation: &str,
    ) -> usize {
        self.service.as_ref().map_or(0, |service| {
            service
                .list_for(conversation)
                .map_or(0, |items| items.len())
        })
    }

    /// An archived conversation's automations stop running; unarchiving
    /// restores only the ones the archive paused. Returns how many were updated.
    pub(in crate::app) fn set_conversation_automations_archived(
        &self,
        conversation: &str,
        archived: bool,
    ) -> usize {
        let Some(service) = &self.service else {
            return 0;
        };
        let result = if archived {
            service.archive_conversation(conversation)
        } else {
            service.unarchive_conversation(conversation)
        };
        match result {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(
                    %error,
                    archived,
                    "could not update conversation automations for archive"
                );
                0
            }
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn test_page(&self) -> AutomationPage {
        self.automation_page()
    }

    /// Resolve the exact persisted result without changing the current view.
    /// A different active workspace is fine. Never substitute it for an
    /// unavailable owner scope or fall back to the latest run.
    pub(in crate::app) fn notification_page(
        &self,
        run_id: flowy_automation::RunId,
        conversation_id: &str,
    ) -> Option<AutomationPage> {
        let mut page = self.load_page(AutomationView::Run(run_id));
        let [run] = page.runs.as_slice() else {
            return None;
        };
        if page.error.is_some() || run.id != run_id || !run.status.is_final() {
            return None;
        }
        if !page.automations.iter().any(|task| {
            task.id == run.automation_id
                && task.conversation_id == conversation_id
        }) {
            return None;
        }
        page.feedback = None;
        Some(page)
    }

    fn automation_page(&self) -> AutomationPage {
        self.load_page(self.view())
    }

    fn load_page(&self, view: AutomationView) -> AutomationPage {
        let mut page = AutomationPage {
            view,
            feedback: self.feedback,
            ..AutomationPage::default()
        };
        let Some(service) = &self.service else {
            page.error = Some(self.startup_notice.unwrap_or("auto.load_error"));
            return page;
        };
        // A selected run can outlive the workspace or the conversation.
        // Recheck its owner on every refresh, not just on notification clicks.
        let target = |id| {
            let task = service.get(id)?;
            self.agent
                .as_ref()
                .is_some_and(|agent| {
                    service.owns(&task)
                        && agent.automation_target_is_available(&task)
                })
                .then_some(task)
                .ok_or(ServiceError::NotFound)
        };
        let loaded = match view {
            AutomationView::List => {
                page.feedback = page.feedback.or(self.startup_notice);
                service.list().map(|tasks| {
                    (
                        tasks
                            .into_iter()
                            .filter(|t| {
                                t.owner_key.is_none() || service.owns(t)
                            })
                            .collect(),
                        Vec::new(),
                    )
                })
            }
            AutomationView::Detail(id) => target(id).and_then(|task| {
                page.waiting_since = service.waiting_since(id)?;
                Ok((vec![task], service.history(id, KEEP_RUNS)?))
            }),
            AutomationView::Run(id) => service.run(id).and_then(|run| {
                let run = run.ok_or(ServiceError::NotFound)?;
                if let Some(previous) = run.previous_run_id
                    && service.run(previous)?.is_some_and(|prior| {
                        prior.automation_id == run.automation_id
                            && prior.id != run.id
                    })
                {
                    page.previous_run = Some(previous);
                }
                Ok((vec![target(run.automation_id)?], vec![run]))
            }),
        };
        if let Ok((tasks, runs)) = loaded {
            page.automations = tasks;
            page.runs = runs;
        } else {
            page.view = AutomationView::List;
            page.error = Some("auto.load_error");
            page.feedback = None;
        }
        page
    }

    /// Returns `Some(page)` when the automation manager should render it, or
    /// `None` so an empty list shows the welcome canvas.
    #[must_use]
    fn visible_automation_page(&self) -> Option<AutomationPage> {
        let page = self.automation_page();
        (page.view != AutomationView::List
            || !page.automations.is_empty()
            || self.startup_notice.is_some()
            || page.error.is_some())
        .then_some(page)
    }

    /// Computes refresh events for the current active conversation and section.
    #[must_use]
    pub(in crate::app) fn refresh(
        &self,
        active_session_id: Option<&str>,
        active_scope_key: Option<&str>,
        on_automation_section: bool,
    ) -> Vec<AutomationRuntimeEvent> {
        let mut events = Vec::with_capacity(3);
        events.push(AutomationRuntimeEvent::RunsChanged);
        events.push(AutomationRuntimeEvent::ConversationAutomationsUpdated(
            self.conversation_automations(active_session_id, active_scope_key),
        ));
        if on_automation_section {
            events.push(AutomationRuntimeEvent::PageUpdated(
                self.visible_automation_page(),
            ));
        }
        events
    }

    /// Executes one [`AutomationUiAction`] against the backing service and
    /// returns the ordered host UI side effects to apply synchronously.
    pub(in crate::app) fn handle_automation_action(
        &mut self,
        action: &AutomationUiAction,
        active_session_id: Option<&str>,
        active_scope_key: Option<&str>,
        on_automation_section: bool,
    ) -> Vec<AutomationRuntimeEvent> {
        use AutomationUiAction as A;
        match action {
            A::Navigate(view) => {
                self.view = *view;
                self.feedback = None;
                return self.refresh(
                    active_session_id,
                    active_scope_key,
                    on_automation_section,
                );
            }
            A::OpenConversation(conversation) => {
                return vec![AutomationRuntimeEvent::OpenConversation(
                    conversation.clone(),
                )];
            }
            _ => {}
        }
        let chat_action = matches!(
            action,
            A::Retry(..)
                | A::RunNow(_)
                | A::Cancel(_)
                | A::Confirm(..)
                | A::Pause(_)
                | A::Resume(_)
        );
        let Some(service) = self.service.clone() else {
            if !on_automation_section && chat_action {
                return vec![AutomationRuntimeEvent::Notice(
                    "auto.unavailable",
                )];
            }
            return Vec::new();
        };
        let result = match action {
            A::OpenReview(id) => {
                let items = self.conversation_automations(
                    active_session_id,
                    active_scope_key,
                );
                let Some(item) = items.iter().find(|item| {
                    item.automation.id == *id && item.review.is_some()
                }) else {
                    return vec![AutomationRuntimeEvent::Notice(
                        "auto.unavailable",
                    )];
                };
                let session_id = item.automation.conversation_id.clone();
                return vec![
                    AutomationRuntimeEvent::OpenConversation(
                        session_id.clone(),
                    ),
                    AutomationRuntimeEvent::ConversationAutomationsUpdated(
                        items,
                    ),
                    AutomationRuntimeEvent::OpenAutomationsPopover {
                        session_id,
                        target: Some(*id),
                    },
                ];
            }
            A::Save(id, input) => {
                service.update(*id, input.clone()).map(|_| "auto.saved")
            }
            A::Recovery(item, enable) => service
                .set_same_day_recovery(item, *enable)
                .map(|_| "auto.saved"),
            A::Pause(id) => service.pause(*id).map(|_| "auto.saved"),
            A::Resume(id) => service.resume(*id).map(|_| "auto.saved"),
            A::Delete(id) => service.delete(*id).map(|()| {
                self.view = AutomationView::List;
                "auto.saved"
            }),
            A::Cancel(run_id) => Ok(if service.cancel(*run_id) {
                "auto.cancelled"
            } else {
                "auto.invalid"
            }),
            A::RunNow(id) => service.run_now(*id).map(|_| {
                if on_automation_section {
                    "auto.saved"
                } else {
                    "auto.retry_started"
                }
            }),
            A::Retry(id, run_id) => service
                .retry_result(*id, *run_id)
                .map(|_| "auto.retry_started"),
            A::Confirm(id, card) => service.get(*id).and_then(|task| {
                if Some(task.conversation_id.as_str()) != active_session_id
                    || active_scope_key.is_none()
                    || automation_context_scope_key(&task).as_deref()
                        != active_scope_key
                {
                    return Err(ServiceError::NotVerified);
                }
                service
                    .approve(*id, card.ok_or(ServiceError::NotVerified)?)
                    .map(|run| {
                        if run.is_some() {
                            "auto.running"
                        } else {
                            "auto.saved"
                        }
                    })
            }),
            A::DismissReview(id) => {
                service.dismiss_review(*id);
                return self.refresh(
                    active_session_id,
                    active_scope_key,
                    on_automation_section,
                );
            }
            A::StartupSettings | A::Navigate(_) | A::OpenConversation(_) => {
                return Vec::new();
            }
        };
        let saved = matches!(action, A::Save(..)) && result.is_ok();
        let retry_target = match action {
            A::Retry(id, _) => Some(*id),
            _ => None,
        };
        let is_retry = retry_target.is_some();
        let needs_confirm_popover =
            matches!(result, Err(ServiceError::NotVerified))
                .then_some(retry_target)
                .flatten();
        let feedback_key = match result {
            Ok(key) => key,
            Err(ServiceError::NotVerified) if is_retry => "auto.needs_confirm",
            Err(ServiceError::NotVerified) => "auto.not_verified",
            Err(ServiceError::NotFound) => "auto.not_found",
            Err(ServiceError::Invalid("archived")) => {
                "auto.archived_cannot_run"
            }
            Err(ServiceError::Invalid(_) | ServiceError::Schedule(_)) => {
                "auto.invalid"
            }
            Err(
                ServiceError::Store(_)
                | ServiceError::Start(flowy_automation::StartError::Store(_)),
            ) => "auto.load_error",
            Err(ServiceError::Start(
                flowy_automation::StartError::AlreadyRunning,
            )) => "auto.already_running",
            Err(ServiceError::Start(
                flowy_automation::StartError::SignedOut
                | flowy_automation::StartError::NotReady,
            )) => "auto.unavailable",
        };
        self.feedback = Some(feedback_key);
        let mut events = Vec::new();
        if saved {
            events.push(AutomationRuntimeEvent::CloseEditor);
        }
        events.extend(self.refresh(
            active_session_id,
            active_scope_key,
            on_automation_section,
        ));
        if !on_automation_section && chat_action {
            events.push(AutomationRuntimeEvent::Notice(feedback_key));
            if let (Some(target_id), Some(sid)) =
                (needs_confirm_popover, active_session_id)
            {
                events.push(AutomationRuntimeEvent::OpenAutomationsPopover {
                    session_id: sid.to_owned(),
                    target: Some(target_id),
                });
            }
        }
        events
    }

    #[must_use]
    const fn view(&self) -> AutomationView {
        self.view
    }

    pub(in crate::app) const fn set_view(&mut self, view: AutomationView) {
        self.view = view;
        self.feedback = None;
    }

    #[cfg(test)]
    #[must_use]
    pub(in crate::app) const fn feedback(&self) -> Option<&'static str> {
        self.feedback
    }

    #[must_use]
    pub(in crate::app) const fn service(
        &self,
    ) -> Option<&Arc<AutomationService>> {
        match &self.service {
            Some(service) => Some(service),
            None => None,
        }
    }

    #[must_use]
    fn runs_rev(&self) -> u64 {
        self.service
            .as_ref()
            .map_or(0, |service| service.runs_revision())
    }
}

/// Collects undelivered interrupted runs alongside their owning automations.
fn collect_interrupted_deliveries(
    store: &AutomationStore,
    interrupted: Vec<Run>,
) -> Vec<(Automation, Run)> {
    let mut pending = Vec::new();
    for run in interrupted {
        if run.delivered_at_ms.is_some() {
            continue;
        }
        match store.get(run.automation_id) {
            Ok(Some(automation)) => pending.push((automation, run)),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    run = %run.id,
                    "could not load automation for interrupted run delivery"
                );
            }
        }
    }
    pending
}

/// Writes back runs interrupted by a prior process exit so users see the
/// interrupted result card (with Retry) without ever auto-rerunning them.
async fn deliver_interrupted_runs(
    store: Arc<AutomationStore>,
    executor: Arc<dyn RunExecutor>,
    pending: Vec<(Automation, Run)>,
) {
    for (automation, run) in pending {
        if executor.deliver(&automation, &run).await
            && let Err(error) = store.mark_delivered(run.id, now_ms())
        {
            tracing::warn!(
                %error,
                run = %run.id,
                "recording interrupted run delivery failed"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use flowy_agent::{AgentHandle, LlmConfig, TurnScope};
    use flowy_automation::schedule::{
        CalendarFrequency, CalendarRule, TriggerSpec,
    };
    use flowy_automation::{
        Access, Action, Automation, AutomationId, AutomationStore, CancelToken,
        DeliverFuture, Run, RunExecutor, RunFuture, RunId, RunOutcome,
        RunReport, RunStatus, Worker, WorkerConfig,
    };

    use super::{
        AutomationRuntime, AutomationService, AutomationView,
        collect_interrupted_deliveries, deliver_interrupted_runs,
    };

    #[derive(Default)]
    struct CountingExecutor {
        runs: AtomicUsize,
        deliveries: AtomicUsize,
    }

    impl RunExecutor for CountingExecutor {
        fn account_key(&self) -> Option<String> {
            Some("test-a".into())
        }

        fn run<'a>(
            &'a self,
            _automation: &'a Automation,
            _run_id: RunId,
            _cancel: CancelToken,
        ) -> RunFuture<'a> {
            Box::pin(async move {
                self.runs.fetch_add(1, Ordering::SeqCst);
                RunReport::new(None, RunOutcome::Succeeded)
            })
        }

        fn deliver<'a>(
            &'a self,
            _automation: &'a Automation,
            _run: &'a Run,
        ) -> DeliverFuture<'a> {
            Box::pin(async move {
                self.deliveries.fetch_add(1, Ordering::SeqCst);
                true
            })
        }
    }

    #[gpui::test]
    fn startup_interrupted_delivery_delivers_undelivered_once_without_rerunning(
        cx: &gpui::TestAppContext,
    ) {
        let store = Arc::new(AutomationStore::open_in_memory().unwrap());
        let task = Automation {
            owner_key: Some("test-a".into()),
            id: AutomationId::generate(),
            conversation_id: "conv-boot".to_owned(),
            title: "Boot Task".to_owned(),
            action: Action::AgentTask {
                prompt: "check".to_owned(),
            },
            trigger: TriggerSpec::Calendar(CalendarRule {
                time_zone: "Etc/UTC".parse().unwrap(),
                local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                frequency: CalendarFrequency::Daily,
            }),
            access: Access::Read,
            enabled: true,
            paused_reason: None,
            grant: None,
            next_run_at_ms: None,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
            context_scope_json: Some(
                "{\"origin\":{\"kind\":\"home\"}}".to_owned(),
            ),
        };
        store.bind_host(task.owner_key.as_deref().unwrap()).unwrap();
        store.save(&task).unwrap();

        let undelivered = Run::started(task.id, 2_000);
        let mut already_delivered = Run::started(task.id, 2_500);
        already_delivered.delivered_at_ms = Some(2_600);
        store.save_run(&undelivered).unwrap();
        store.save_run(&already_delivered).unwrap();

        let interrupted = store.mark_running_interrupted(3_000).unwrap();
        assert_eq!(interrupted.len(), 2);

        let pending = collect_interrupted_deliveries(&store, interrupted);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].1.id, undelivered.id);
        assert_eq!(pending[0].1.status, RunStatus::Interrupted);

        let executor = Arc::new(CountingExecutor::default());
        let store_for_task = Arc::clone(&store);
        let exec_for_task = executor.clone();
        cx.background_executor
            .spawn(async move {
                deliver_interrupted_runs(
                    store_for_task,
                    exec_for_task,
                    pending,
                )
                .await;
            })
            .detach();
        cx.run_until_parked();

        assert_eq!(
            executor.runs.load(Ordering::SeqCst),
            0,
            "interrupted startup delivery must NEVER auto-rerun"
        );
        assert_eq!(executor.deliveries.load(Ordering::SeqCst), 1);
        let saved = store.run(undelivered.id).unwrap().unwrap();
        assert_eq!(saved.status, RunStatus::Interrupted);
        assert!(
            saved.delivered_at_ms.is_some(),
            "delivered_at_ms must be recorded after delivery"
        );
    }

    #[test]
    fn conversation_topbar_filters_by_active_scope_and_hides_legacy_rows() {
        let store = Arc::new(AutomationStore::open_in_memory().unwrap());
        let make = |scope: Option<&TurnScope>| Automation {
            owner_key: Some("test-a".into()),
            id: AutomationId::generate(),
            conversation_id: "r-main".into(),
            title: "task".into(),
            action: Action::Reminder {
                text: "hello".into(),
            },
            trigger: TriggerSpec::Once {
                scheduled_at_ms: flowy_automation::now_ms() + 3_600_000,
            },
            access: Access::Read,
            enabled: true,
            paused_reason: None,
            grant: None,
            next_run_at_ms: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            context_scope_json: scope
                .map(|scope| serde_json::to_string(scope).unwrap()),
        };
        let scope_a = TurnScope::project(
            Some("alpha".into()),
            std::path::PathBuf::from("C:/flowy-fixture-alpha"),
        );
        let scope_b = TurnScope::project(
            Some("beta".into()),
            std::path::PathBuf::from("C:/flowy-fixture-beta"),
        );
        let home = TurnScope::home();
        let task_a = make(Some(&scope_a));
        let task_b = make(Some(&scope_b));
        let task_home = make(Some(&home));
        let legacy = make(None);
        for task in [&task_a, &task_b, &task_home, &legacy] {
            store.save(task).unwrap();
        }
        let key_a = flowy_agent::automation_context_scope_key(&task_a).unwrap();
        let key_b = flowy_agent::automation_context_scope_key(&task_b).unwrap();
        let key_home =
            flowy_agent::automation_context_scope_key(&task_home).unwrap();
        let helper_root = std::env::temp_dir().join(format!(
            "flowy-app-auto-scope-{}-{}",
            std::process::id(),
            flowy_automation::now_ms()
        ));
        std::fs::create_dir_all(&helper_root).unwrap();
        let handle = AgentHandle::with_config(
            helper_root.clone(),
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..LlmConfig::default()
            },
        );
        let worker = Worker::start(
            Arc::clone(&store),
            Arc::new(CountingExecutor::default()),
            WorkerConfig {
                tick: std::time::Duration::from_secs(3600),
                run_timeout: std::time::Duration::from_secs(60),
            },
            handle.runtime_handle(),
        );
        let runtime = AutomationRuntime {
            service: Some(Arc::new(AutomationService::new(
                Arc::clone(&store),
                worker,
            ))),
            account_key: None,
            agent: Some(handle.clone()),
            view: AutomationView::List,
            feedback: None,
            startup_notice: None,
            poll_task: None,
            generation: 0,
            store_root: std::path::PathBuf::new(),
        };
        let ids = |key: Option<&str>| {
            runtime
                .conversation_automations(Some("r-main"), key)
                .into_iter()
                .map(|item| item.automation.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Some(&key_a)), vec![task_a.id]);
        assert_eq!(ids(Some(&key_b)), vec![task_b.id]);
        assert_eq!(ids(Some(&key_home)), vec![task_home.id]);
        assert_eq!(ids(None), Vec::<AutomationId>::new());
        assert_eq!(ids(Some("unknown-scope")), Vec::<AutomationId>::new());
        drop(runtime);
        drop(handle);
        let _ = std::fs::remove_dir_all(helper_root);
    }

    #[gpui::test]
    fn review_r9_legacy_store_is_recoverable_but_never_attached(
        cx: &gpui::TestAppContext,
    ) {
        use crate::app::test_support::{open_sized_app, test_root};
        let root = test_root("unassigned-automations");
        let dir = root.join("automation");
        let db =
            AutomationStore::open(&dir.join("automations.sqlite3")).unwrap();
        let task = Automation {
            id: AutomationId::generate(),
            owner_key: None,
            conversation_id: "legacy-router".into(),
            title: "private legacy title".into(),
            action: Action::Reminder {
                text: "private reminder".into(),
            },
            trigger: TriggerSpec::Once {
                scheduled_at_ms: 1000,
            },
            access: Access::Read,
            enabled: true,
            paused_reason: None,
            grant: None,
            next_run_at_ms: Some(1000),
            created_at_ms: 100,
            updated_at_ms: 100,
            context_scope_json: None,
        };
        db.save(&task).unwrap();
        let run = Run::started(task.id, 200);
        db.save_run(&run).unwrap();
        drop(db);
        for id in [101, 202] {
            crate::session::SessionStore::new(root.clone())
                .save(&crate::session::Session {
                    user_id: Some(id),
                    email: format!("{id}@example.com"),
                    access_token: "test".into(),
                    display_name: "local".into(),
                })
                .unwrap();
            let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
            app.update(&mut vcx, |app, cx| {
                app.cloud_sync.update(
                    cx,
                    crate::app::runtime::cloud_sync::CloudSyncRuntime::reset,
                );
                let rt = app.automations.read(cx);
                let service = rt.service().unwrap();
                assert_eq!(service.list().unwrap().len(), 0);
                assert_eq!(service.run(run.id).unwrap(), None);
                let page = rt
                    .visible_automation_page()
                    .expect("show a non-sensitive recovery notice");
                assert_eq!(page.feedback, Some("auto.legacy_archive"));
                assert_eq!(page.automations.len(), 0);
                assert_eq!(page.runs.len(), 0);
            });
        }
        let archived = dir.join("unassigned/automations.sqlite3");
        assert!(flowy_core::fs::is_file(&archived));
        let snapshot = AutomationStore::open(&archived).unwrap();
        assert_eq!(snapshot.get(task.id).unwrap(), Some(task));
        assert_eq!(snapshot.run(run.id).unwrap(), Some(run));
        drop(snapshot);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn detached_service_cannot_revoke_a_new_grant() {
        let root = crate::app::test_support::test_root("detached-account");
        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let store = Arc::new(AutomationStore::open_in_memory().unwrap());
        let open = || {
            let worker = Worker::start(
                store.clone(),
                Arc::new(CountingExecutor::default()),
                WorkerConfig::default(),
                handle.runtime_handle(),
            );
            Arc::new(AutomationService::new(store.clone(), worker))
        };
        let mut runtime = AutomationRuntime::new(root.clone());
        runtime.account_key = Some("a".into());
        runtime.service = Some(open());
        runtime.pause_all_for_service_switch();
        let peer = open();
        let task = peer
            .create(
                "owner",
                flowy_automation::AutomationInput {
                    title: "New".into(),
                    action: Action::Reminder { text: "New".into() },
                    access: Access::Read,
                    trigger: TriggerSpec::Once {
                        scheduled_at_ms: flowy_automation::now_ms() + 3_600_000,
                    },
                },
            )
            .unwrap();
        runtime.pause_all_for_service_switch();
        assert!(peer.get(task.id).unwrap().enabled);
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }

    fn check_pending(access: Access) {
        use super::AutomationRuntimeEvent as E;
        let root = crate::app::test_support::test_root("pending-action");
        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let executor = Arc::new(CountingExecutor::default());
        let store = Arc::new(AutomationStore::open_in_memory().unwrap());
        let worker = Worker::start(
            store.clone(),
            executor.clone(),
            WorkerConfig::default(),
            handle.runtime_handle(),
        );
        let service = Arc::new(AutomationService::new(store, worker));
        let task = service
            .create_pending_in_scope(
                "r-main",
                flowy_automation::AutomationInput {
                    title: "Daily".into(),
                    action: Action::AgentTask {
                        prompt: "inspect notes".into(),
                    },
                    access,
                    trigger: TriggerSpec::Once {
                        scheduled_at_ms: flowy_automation::now_ms() + 3_600_000,
                    },
                },
                &serde_json::to_string(&TurnScope::home()).unwrap(),
            )
            .unwrap();
        let key = flowy_agent::automation_context_scope_key(&task).unwrap();
        service.set_signed_in(true);
        let mut runtime = AutomationRuntime::new(root.clone());
        runtime.service = Some(service.clone());
        let _ = runtime.handle_automation_action(
            &super::AutomationUiAction::RunNow(task.id),
            Some("r-main"),
            Some(&key),
            false,
        );
        let _ = runtime.handle_automation_action(
            &super::AutomationUiAction::RunNow(task.id),
            Some("r-main"),
            Some(&key),
            true,
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        let actual = (
            runtime.feedback(),
            service.history(task.id, 10).unwrap().len(),
            executor.runs.load(Ordering::SeqCst),
        );
        let card = runtime.conversation_automations(Some("r-main"), Some(&key))
            [0]
        .review
        .unwrap();
        let review = super::AutomationUiAction::OpenReview(task.id);
        let events = runtime.handle_automation_action(
            &review,
            Some("r-main"),
            Some(&key),
            true,
        );
        assert!(matches!(events.as_slice(), [
            E::OpenConversation(session),
            E::ConversationAutomationsUpdated(_),
            E::OpenAutomationsPopover {target:Some(id), ..},
        ] if session == "r-main" && *id == task.id));
        let confirm = super::AutomationUiAction::Confirm(task.id, Some(card));
        for (session, scope) in [("other", key.as_str()), ("r-main", "other")] {
            assert_eq!(
                runtime.handle_automation_action(
                    &review,
                    Some(session),
                    Some(scope),
                    true
                ),
                vec![E::Notice("auto.unavailable")]
            );
            let _ = runtime.handle_automation_action(
                &confirm,
                Some(session),
                Some(scope),
                false,
            );
            assert_eq!(service.history(task.id, 10).unwrap().len(), 0);
        }
        for _ in 0..2 {
            let _ = runtime.handle_automation_action(
                &confirm,
                Some("r-main"),
                Some(&key),
                false,
            );
        }
        assert_eq!(service.history(task.id, 10).unwrap().len(), 1);
        runtime.stop();
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
        assert_eq!(actual, (Some("auto.not_verified"), 0, 0));
    }

    #[test]
    fn t3d_pending_read() {
        check_pending(Access::Read);
    }

    #[test]
    fn t3d_pending_write() {
        check_pending(Access::Write);
    }
}
