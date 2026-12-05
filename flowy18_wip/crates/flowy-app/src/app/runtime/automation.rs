//! Automation wiring: the store, worker and service behind the automation
//! page and the Worker tools. Runs report inside their own conversation, so
//! there are no separate run notifications here.

use std::sync::Arc;
use std::time::Duration;

use flowy_automation::{
    Automation, AutomationService, AutomationStore, Run, RunExecutor,
    ServiceError, Worker, WorkerConfig, now_ms,
};
use flowy_studio::{
    AutomationPage, AutomationUiAction, AutomationView, ConversationAutomation,
};
use gpui::{Context, Task};

use crate::app::{FlowyApp, Section};

/// Finished runs kept per automation.
const KEEP_RUNS: usize = 20;
const REFRESH: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(in crate::app) struct AutomationState {
    pub(in crate::app) service: Option<Arc<AutomationService>>,
    pub(in crate::app) view: AutomationView,
    pub(in crate::app) feedback: Option<&'static str>,
    watch: Option<Task<()>>,
}

impl FlowyApp {
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "GPUI Context is forwarded to entity updates"
    )]
    pub(in crate::app) fn start_automation(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.studio.read(cx).agent.clone();
        let path = self
            .store
            .root()
            .join("automation")
            .join("automations.sqlite3");
        let store = match AutomationStore::open(&path) {
            Ok(store) => Arc::new(store),
            Err(error) => {
                tracing::warn!(%error, "automation store unavailable");
                return;
            }
        };
        let interrupted = match store.mark_running_interrupted(now_ms()) {
            Ok(runs) => runs,
            Err(error) => {
                tracing::warn!(%error, "could not mark running automations interrupted");
                Vec::new()
            }
        };
        if let Err(error) = store.prune(KEEP_RUNS) {
            tracing::warn!(%error, "could not prune automation runs");
        }
        let executor = agent.automation_executor();
        let runtime = agent.runtime_handle();
        let worker = Worker::start(
            Arc::clone(&store),
            Arc::clone(&executor),
            WorkerConfig::default(),
            runtime.clone(),
        );
        let pending_deliveries =
            collect_interrupted_deliveries(&store, interrupted);
        if !pending_deliveries.is_empty() {
            let store_for_delivery = Arc::clone(&store);
            let executor_for_delivery = Arc::clone(&executor);
            runtime.spawn(async move {
                deliver_interrupted_runs(
                    store_for_delivery,
                    executor_for_delivery,
                    pending_deliveries,
                )
                .await;
            });
        }
        let service = Arc::new(AutomationService::new(store, worker));
        service.set_signed_in(self.auth.session.is_some());
        agent.set_automation_service(Some(Arc::clone(&service)));
        self.automations.service = Some(service);
        self.automations.watch = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                if weak.update(cx, Self::refresh_automation).is_err() {
                    break;
                }
            }
        }));
    }

    /// Runs only happen while signed in; signing out cancels them.
    pub(in crate::app) fn set_automation_signed_in(&self, signed_in: bool) {
        if let Some(service) = &self.automations.service {
            service.set_signed_in(signed_in);
        }
    }

    /// Stops scheduled runs, cancels in-flight runs, and drops the worker and
    /// refresh task before agent shutdown flushes session state.
    pub(in crate::app) fn stop_automation_runtime(&mut self) {
        self.set_automation_signed_in(false);
        self.automations.watch = None;
        self.automations.service = None;
    }

    /// A deleted conversation takes its automations with it.
    pub(in crate::app) fn delete_conversation_automations(
        &self,
        conversation: &str,
    ) {
        if let Some(service) = &self.automations.service
            && let Err(error) = service.delete_conversation(conversation)
        {
            tracing::warn!(%error, "could not delete conversation automations");
        }
    }

    /// The open conversation's scheduled tasks, for the chat top bar.
    fn conversation_automations(
        &self,
        cx: &Context<'_, Self>,
    ) -> Vec<ConversationAutomation> {
        let Some(service) = &self.automations.service else {
            return Vec::new();
        };
        let Some(conversation) = self.studio.read(cx).agent.active_session_id()
        else {
            return Vec::new();
        };
        service
            .list_for(&conversation)
            .unwrap_or_default()
            .into_iter()
            .map(|automation| {
                let last_run = service
                    .history(automation.id, 1)
                    .ok()
                    .and_then(|runs| runs.into_iter().next());
                ConversationAutomation {
                    automation,
                    last_run,
                }
            })
            .collect()
    }

    /// How many scheduled tasks a conversation owns, for the delete
    /// confirmation.
    pub(in crate::app) fn conversation_automation_count(
        &self,
        conversation: &str,
    ) -> usize {
        self.automations.service.as_ref().map_or(0, |service| {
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
        let Some(service) = &self.automations.service else {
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

    pub(in crate::app) fn refresh_automation(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.sync_automation_notifications(cx);
        let items = self.conversation_automations(cx);
        self.studio.update(cx, |panel, cx| {
            panel.set_conversation_automations(items, cx);
        });
        if self.section != Section::Automation {
            return;
        }
        let page = self.automation_page();
        // An empty list shows the welcome canvas.
        let page = (page.view != AutomationView::List
            || !page.automations.is_empty()
            || page.error.is_some())
        .then_some(page);
        self.studio
            .update(cx, |panel, cx| panel.set_automation_page(page, cx));
    }

    fn automation_page(&self) -> AutomationPage {
        let view = self.automations.view;
        let mut page = AutomationPage {
            view,
            feedback: self.automations.feedback,
            ..AutomationPage::default()
        };
        let Some(service) = &self.automations.service else {
            page.error = Some("auto.load_error");
            return page;
        };
        let loaded = service.list().and_then(|automations| {
            page.automations = automations;
            page.runs = match view {
                AutomationView::List => Vec::new(),
                AutomationView::Detail(id) => service.history(id, KEEP_RUNS)?,
                AutomationView::Run(run_id) => {
                    service.run(run_id)?.into_iter().collect()
                }
            };
            Ok(())
        });
        if loaded.is_err() {
            page.error = Some("auto.load_error");
        }
        page
    }

    pub(in crate::app) fn handle_automation_action(
        &mut self,
        action: &AutomationUiAction,
        cx: &mut Context<'_, Self>,
    ) {
        use AutomationUiAction as A;
        match action {
            A::Navigate(view) => {
                self.automations.view = *view;
                self.automations.feedback = None;
                self.refresh_automation(cx);
                return;
            }
            A::OpenConversation(conversation) => {
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(conversation, cx);
                });
                return;
            }
            _ => {}
        }
        let chat_action = matches!(
            action,
            A::Retry(_)
                | A::RunNow(_)
                | A::Cancel(_)
                | A::Confirm(_)
                | A::Pause(_)
                | A::Resume(_)
        );
        let Some(service) = self.automations.service.clone() else {
            if self.section != Section::Automation && chat_action {
                self.studio.update(cx, |panel, cx| {
                    panel.note("auto.unavailable", cx);
                });
            }
            return;
        };
        let result = match action {
            A::Save(id, input) => {
                service.update(*id, input.clone()).map(|_| "auto.saved")
            }
            A::Pause(id) => service.pause(*id).map(|_| "auto.saved"),
            A::Resume(id) => service.resume(*id).map(|_| "auto.saved"),
            A::Delete(id) => service.delete(*id).map(|()| {
                self.automations.view = AutomationView::List;
                "auto.saved"
            }),
            A::Cancel(run_id) => Ok(if service.cancel(*run_id) {
                "auto.cancelled"
            } else {
                "auto.invalid"
            }),
            A::RunNow(id) => service.run_now(*id).map(|_| {
                if self.section == Section::Automation {
                    "auto.saved"
                } else {
                    "auto.retry_started"
                }
            }),
            A::Retry(id) => {
                service.retry_run(*id).map(|_| "auto.retry_started")
            }
            A::Confirm(id) => service.confirm(*id).map(|_| "auto.saved"),
            A::Navigate(_) | A::OpenConversation(_) => return,
        };
        let saved = matches!(action, A::Save(..)) && result.is_ok();
        let retry_target = match action {
            A::Retry(id) => Some(*id),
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
        self.automations.feedback = Some(feedback_key);
        if saved {
            self.studio
                .update(cx, flowy_studio::StudioPanel::close_automation_editor);
        }
        self.refresh_automation(cx);
        if self.section != Section::Automation && chat_action {
            self.studio.update(cx, |panel, cx| {
                panel.note(feedback_key, cx);
                if let Some(target_id) = needs_confirm_popover {
                    panel.open_automations_popover(Some(target_id), cx);
                }
            });
        }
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

    use flowy_automation::schedule::{
        CalendarFrequency, CalendarRule, TriggerSpec,
    };
    use flowy_automation::{
        Access, Action, Automation, AutomationId, AutomationStore, CancelToken,
        DeliverFuture, Run, RunExecutor, RunFuture, RunId, RunOutcome,
        RunReport, RunStatus,
    };

    use super::{collect_interrupted_deliveries, deliver_interrupted_runs};

    #[derive(Default)]
    struct CountingExecutor {
        runs: AtomicUsize,
        deliveries: AtomicUsize,
    }

    impl RunExecutor for CountingExecutor {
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
        };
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
}
