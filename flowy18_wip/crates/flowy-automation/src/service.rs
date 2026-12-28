//! The single entry point used by the model tools (create and manage) and the
//! automation page (view, edit, pause, delete).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::model::{Access, RecoveryGrant};
use crate::model::{
    Action, Automation, AutomationId, AutomationInput, Grant, PausedReason,
    Run, RunId, RunStatus, now_ms,
};
use crate::schedule::{ScheduleError, TriggerSpec};
use crate::store::{AutomationStore, StoreError};
use crate::worker::{StartError, Worker};

/// Ephemeral host capability. Never serialized into model input or run history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewCard(uuid::Uuid);

struct Trial {
    run: RunId,
    approved: Automation,
    _reservation: crate::store::LiveRun,
}
#[derive(Default)]
struct Reviews {
    cards: HashMap<AutomationId, (ReviewCard, String, Automation)>,
    trials: HashMap<AutomationId, Trial>,
}
impl Reviews {
    fn revoke(&mut self, id: AutomationId) {
        self.cards.remove(&id);
        self.trials.remove(&id);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    #[error("automation not found")]
    NotFound,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("host confirmation required for this definition")]
    NotVerified,
    #[error(transparent)]
    Start(#[from] StartError),
}

pub struct AutomationService {
    store: Arc<AutomationStore>,
    worker: Worker,
    reviews: Arc<Mutex<Reviews>>,
}

impl std::fmt::Debug for AutomationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AutomationService")
    }
}

impl AutomationService {
    pub fn pending_occurrences(
        &self,
        id: AutomationId,
    ) -> Result<Vec<Run>, ServiceError> {
        Ok(self.store.pending_occurrences(id)?)
    }

    pub fn waiting_since(
        &self,
        id: AutomationId,
    ) -> Result<Option<i64>, ServiceError> {
        Ok(self.store.waiting_since(id)?)
    }

    /// Host-only decision from the displayed definition. Existing grants,
    /// tool calls and successful trial deliveries cannot opt into recovery.
    pub fn set_same_day_recovery(
        &self,
        expected: &Automation,
        enable: bool,
    ) -> Result<Automation, ServiceError> {
        if !self.worker.is_active() {
            return Err(StartError::SignedOut.into());
        }
        if !self.owns(expected) {
            return Err(ServiceError::NotVerified);
        }
        let mut task = expected.clone();
        let grant = task.grant.as_mut().ok_or(ServiceError::NotVerified)?;
        let now = now_ms();
        if !task.enabled
            || task.paused_reason.is_some()
            || !grant.covers(&task.action, task.access)
            || enable
                && (task.access != Access::Read
                    || task.next_run_at_ms.is_none_or(|due| due <= now)
                    || grant.recovery.is_some())
        {
            return Err(ServiceError::Invalid(
                "ineligible for same-day recovery",
            ));
        }
        grant.recovery = enable.then(|| RecoveryGrant {
            automation_id: task.id,
            action: task.action.clone(),
            conversation_id: task.conversation_id.clone(),
            context_scope_json: task.context_scope_json.clone(),
            trigger: task.trigger,
            // Once labels are shown in UTC. Never infer a device zone.
            timezone: match task.trigger {
                TriggerSpec::Once { .. } => "UTC",
                TriggerSpec::Calendar(rule) => rule.time_zone.name(),
            }
            .to_owned(),
        });
        task.updated_at_ms = now.max(expected.updated_at_ms.saturating_add(1));
        self.replace(expected, task)
    }

    fn replace(
        &self,
        expected: &Automation,
        mut task: Automation,
    ) -> Result<Automation, ServiceError> {
        if !self.store.save_if_current(Some(expected), &mut task)? {
            return Err(ServiceError::Invalid("automation changed"));
        }
        self.worker.wake();
        Ok(task)
    }

    pub fn pending_interruptions(
        &self,
        conversation: &str,
    ) -> Result<Vec<(Automation, Run)>, ServiceError> {
        self.store
            .pending_interruptions(conversation)?
            .into_iter()
            .map(|run| {
                let task = self.get(run.automation_id)?;
                Ok((task, run))
            })
            .collect()
    }

    #[must_use]
    pub fn is_interruption_pending(&self, id: RunId) -> bool {
        self.store.is_interruption_pending(id)
    }

    pub fn mark_delivered(
        &self,
        id: RunId,
        now: i64,
    ) -> Result<bool, ServiceError> {
        Ok(self.store.mark_delivered(id, now)?)
    }

    pub fn new(store: Arc<AutomationStore>, worker: Worker) -> Self {
        Self {
            store,
            worker,
            reviews: Arc::default(),
        }
    }

    /// Before starting the worker, revoke unbound grants and writes with
    /// no verified trial. Return whether the UI should announce the upgrade.
    pub fn require_write_review_on_upgrade(
        &self,
    ) -> Result<bool, ServiceError> {
        self.with_reviews(|reviews| {
            let mut changed = false;
            for mut task in self.list()? {
                let expected = task.clone();
                if (task.owner_key.is_none()
                    || (task.access == crate::Access::Write
                        && matches!(task.action, Action::AgentTask { .. })
                        && task
                            .grant
                            .as_ref()
                            .and_then(|g| g.trial_run_id)
                            .is_none()))
                    && task.paused_reason != Some(PausedReason::Unconfirmed)
                {
                    changed = true;
                    reviews.revoke(task.id);
                    task.enabled = false;
                    task.paused_reason = Some(PausedReason::Unconfirmed);
                    task.grant = None;
                    self.save(task, now_ms(), Some(&expected))?;
                }
            }
            Ok(changed)
        })
    }

    /// Real account switches revoke even dormant grants. Ordinary worker
    /// shutdown must not revoke them.
    pub fn invalidate_account(&self) -> Result<(), ServiceError> {
        self.with_reviews(|reviews| {
            self.worker.pause();
            *reviews = Reviews::default();
            self.store.revoke_account(now_ms())?;
            Ok(())
        })
    }

    #[must_use]
    pub fn owns(&self, task: &Automation) -> bool {
        task.owner_key.is_some() && task.owner_key == self.worker.account_key()
    }

    fn account(&self) -> Result<String, ServiceError> {
        self.worker.account_key().ok_or(ServiceError::NotVerified)
    }

    fn validate_grant(&self, task: &Automation) -> Result<(), ServiceError> {
        if !task.authorized(self.worker.account_key().as_deref()) {
            return Err(ServiceError::NotVerified);
        }
        Ok(())
    }

    /// Monotonic counter bumped whenever any automation run changes state.
    #[must_use]
    pub fn runs_revision(&self) -> u64 {
        self.store.runs_revision()
    }

    /// The worker only runs automations while the user is signed in. Signing
    /// out cancels runs in progress.
    pub fn set_signed_in(&self, signed_in: bool) {
        self.with_reviews(|reviews| {
            if signed_in {
                self.worker.resume();
            } else {
                *reviews = Reviews::default();
                self.worker.pause();
            }
        });
    }

    /// Only the agent creates automations, from inside `conversation_id`.
    /// The new automation is confirmed as submitted; the confirmation card
    /// in the conversation takes over this step later.
    pub fn create(
        &self,
        conversation_id: &str,
        input: AutomationInput,
    ) -> Result<Automation, ServiceError> {
        self.create_with(conversation_id, input, true, None)
    }

    /// Created by the agent on the user's behalf: saved paused, with no
    /// grant, until the user reviews the prompt and access and calls
    /// `approve`. It never runs before that.
    pub fn create_pending(
        &self,
        conversation_id: &str,
        input: AutomationInput,
    ) -> Result<Automation, ServiceError> {
        self.create_with(conversation_id, input, false, None)
    }

    /// Creates a paused automation permanently owned by a validated host
    /// context scope (serialized by the caller). Legacy unscoped creation
    /// stays available to existing UI/API callers but never matches a scoped
    /// agent tool principal.
    pub fn create_pending_in_scope(
        &self,
        conversation_id: &str,
        input: AutomationInput,
        context_scope_json: &str,
    ) -> Result<Automation, ServiceError> {
        if context_scope_json.trim().is_empty() {
            return Err(ServiceError::Invalid("context scope is missing"));
        }
        self.create_with(
            conversation_id,
            input,
            false,
            Some(context_scope_json),
        )
    }

    /// Confirmed variant used by trusted host setup/tests; agent tools always
    /// create unconfirmed agent tasks pending verification.
    pub fn create_in_scope(
        &self,
        conversation_id: &str,
        input: AutomationInput,
        context_scope_json: &str,
    ) -> Result<Automation, ServiceError> {
        if context_scope_json.trim().is_empty() {
            return Err(ServiceError::Invalid("context scope is missing"));
        }
        self.create_with(conversation_id, input, true, Some(context_scope_json))
    }

    fn create_with(
        &self,
        conversation_id: &str,
        input: AutomationInput,
        confirmed: bool,
        context_scope_json: Option<&str>,
    ) -> Result<Automation, ServiceError> {
        validate(&input)?;
        if conversation_id.trim().is_empty() {
            return Err(ServiceError::Invalid("conversation is missing"));
        }
        let now = now_ms();
        validate_trigger(input.trigger, now)?;
        self.with_reviews(|_| {
            self.store.bind_host(&self.account()?)?;
            let grant = confirmed
                .then(|| Grant::confirm(&input.action, input.access, now));
            let automation = Automation {
                id: AutomationId::generate(),
                owner_key: Some(self.account()?),
                conversation_id: conversation_id.to_owned(),
                title: input.title.trim().to_owned(),
                action: input.action,
                trigger: input.trigger,
                access: input.access,
                enabled: confirmed,
                paused_reason: (!confirmed)
                    .then_some(PausedReason::Unconfirmed),
                grant,
                next_run_at_ms: None,
                created_at_ms: now,
                updated_at_ms: now,
                context_scope_json: context_scope_json.map(str::to_owned),
            };
            self.save(automation, now, None)
        })
    }

    /// Only display-title edits preserve the current authorization.
    pub fn update(
        &self,
        id: AutomationId,
        input: AutomationInput,
    ) -> Result<Automation, ServiceError> {
        validate(&input)?;
        let now = now_ms();
        validate_trigger(input.trigger, now)?;
        self.with_reviews(|reviews| {
            let current = self.get(id)?;
            let mut task = current.clone();
            input.title.trim().clone_into(&mut task.title);
            if current.action != input.action
                || current.trigger != input.trigger
                || current.access != input.access
            {
                reviews.revoke(id);
                self.worker.cancel_automation(id);
                task.action = input.action;
                task.trigger = input.trigger;
                task.access = input.access;
                task.enabled = false;
                task.paused_reason = Some(PausedReason::Unconfirmed);
                task.grant = None;
                task.next_run_at_ms = None;
                task.updated_at_ms =
                    now.max(current.updated_at_ms.saturating_add(1));
            }
            self.replace(&current, task)
        })
    }

    /// Keep the review lock until the corresponding store write or worker
    /// dispatch has completed. Releasing it after just changing the map
    /// would allow a concurrent edit to race with a successful callback.
    fn with_reviews<T>(&self, change: impl FnOnce(&mut Reviews) -> T) -> T {
        change(
            &mut self
                .reviews
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Issue a card only for the snapshot actually displayed by the host.
    /// Scope is immutable and recovery policy is fixed for this service.
    #[must_use]
    pub fn review(&self, shown: &Automation) -> Option<ReviewCard> {
        self.with_reviews(|reviews| {
            let key = self.worker.account_key()?;
            // Cancellation and early dispatch failures may skip delivery.
            // A successful trial must stay reserved until finish_trial.
            if let Some(trial) = reviews.trials.get(&shown.id) {
                let run = self.run(trial.run).ok()??;
                if !run.status.is_final() || run.status == RunStatus::Succeeded
                {
                    return None;
                }
                reviews.revoke(shown.id);
            }
            if shown.owner_key.as_ref().is_some_and(|owner| owner != &key)
                || shown.paused_reason != Some(PausedReason::Unconfirmed)
                || !self.worker.is_active()
                || self.get(shown.id).ok()?.ne(shown)
            {
                return None;
            }
            if reviews.cards.get(&shown.id).is_some_and(
                |(_, account, prior)| {
                    account != &key || !prior.same_review(shown)
                },
            ) {
                reviews.cards.remove(&shown.id);
            }
            let entry = reviews.cards.entry(shown.id).or_insert_with(|| {
                (ReviewCard(uuid::Uuid::now_v7()), key, shown.clone())
            });
            Some(entry.0)
        })
    }

    pub fn dismiss_review(&self, id: AutomationId) {
        self.with_reviews(|reviews| {
            reviews.cards.remove(&id);
        });
    }

    /// Serialize consumption, dispatch and registration with revocation and
    /// completion. A fast executor cannot finish before its run ID is bound.
    pub fn approve(
        &self,
        id: AutomationId,
        card: ReviewCard,
    ) -> Result<Option<Run>, ServiceError> {
        self.with_reviews(|reviews| {
            let mut task = self.get(id)?;
            let key = self.account()?;
            let valid = reviews.cards.get(&id).is_some_and(
                |(token, account, shown)| {
                    *token == card
                        && account == &key
                        && shown.same_review(&task)
                },
            );
            if !self.worker.is_active()
                || !valid
                || reviews.trials.contains_key(&id)
                || task.owner_key.as_ref().is_some_and(|owner| owner != &key)
                || task.paused_reason != Some(PausedReason::Unconfirmed)
            {
                return Err(ServiceError::NotVerified);
            }
            reviews.cards.remove(&id);
            validate_trigger(task.trigger, now_ms())?;
            if task.owner_key.is_none() {
                let prior = task.clone();
                task.owner_key = Some(key);
                task = self.replace(&prior, task)?;
            }
            if matches!(task.action, Action::Reminder { .. }) {
                self.enable(task, None)?;
                return Ok(None);
            }
            let reservation = self
                .store
                .reserve_trial(id)?
                .ok_or(StartError::AlreadyRunning)?;
            let weak = Arc::downgrade(&self.reviews);
            let run = self.worker.run_trial(
                &task,
                Box::new(move |run_id| {
                    if let Some(shared) = weak.upgrade() {
                        let mut state = shared
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if state
                            .trials
                            .get(&id)
                            .is_some_and(|t| t.run == run_id)
                        {
                            state.revoke(id);
                        }
                    }
                }),
            )?;
            reviews.trials.insert(
                id,
                Trial {
                    run: run.id,
                    approved: task,
                    _reservation: reservation,
                },
            );
            Ok(Some(run))
        })
    }

    fn enable(
        &self,
        mut task: Automation,
        trial_run_id: Option<RunId>,
    ) -> Result<Automation, ServiceError> {
        let now = now_ms();
        let expected = task.clone();
        validate_trigger(task.trigger, now)?;
        task.grant = Some(Grant {
            trial_run_id,
            ..Grant::confirm(&task.action, task.access, now)
        });
        self.validate_grant(&task)?;
        task.enabled = true;
        self.save(task, now, Some(&expected))
    }

    /// Never infer authorization from timestamps, the most recent run or
    /// redelivery after restart. Only the exact live trial can be consumed.
    pub fn finish_trial(
        &self,
        id: AutomationId,
        run_id: RunId,
    ) -> Result<Option<Automation>, ServiceError> {
        self.with_reviews(|reviews| {
            if reviews.trials.get(&id).map(|trial| trial.run) != Some(run_id) {
                return Ok(None);
            }
            let run = match self.run(run_id) {
                Ok(Some(run)) => run,
                result => {
                    reviews.trials.remove(&id);
                    return result.map(|_| None);
                }
            };
            if !run.status.is_final() {
                return Ok(None);
            }
            let Some(trial) = reviews.trials.remove(&id) else {
                return Ok(None);
            };
            let task = self.get(id)?;
            if !trial.approved.same_review(&task)
                || !self.owns(&task)
                || run.status != RunStatus::Succeeded
                || run.automation_id != id
                || task.paused_reason != Some(PausedReason::Unconfirmed)
            {
                return Ok(None);
            }
            self.enable(task, Some(run_id)).map(Some)
        })
    }

    pub fn pause(&self, id: AutomationId) -> Result<Automation, ServiceError> {
        self.with_reviews(|reviews| {
            let mut automation = self.get(id)?;
            let expected = automation.clone();
            reviews.revoke(id);
            // Pending tasks need a durable revocation even before the first grant.
            if !automation.enabled {
                self.worker.cancel_automation(id);
                if automation.paused_reason == Some(PausedReason::Unconfirmed) {
                    automation.updated_at_ms =
                        now_ms().max(expected.updated_at_ms.saturating_add(1));
                    return self.replace(&expected, automation);
                }
                return Ok(automation);
            }
            automation.enabled = false;
            automation.paused_reason = Some(PausedReason::User);
            let paused = self.save(automation, now_ms(), Some(&expected))?;
            self.worker.cancel_automation(id);
            Ok(paused)
        })
    }

    /// Missed occurrences while paused are not caught up. An automation that
    /// is waiting for confirmation is resumed with `approve`, not here.
    pub fn resume(&self, id: AutomationId) -> Result<Automation, ServiceError> {
        self.with_reviews(|_| {
            let mut automation = self.get(id)?;
            let expected = automation.clone();
            if automation.paused_reason != Some(PausedReason::User) {
                return Err(ServiceError::Invalid(
                    "automation needs to be confirmed again",
                ));
            }
            self.validate_grant(&automation)?;
            automation.enabled = true;
            automation.paused_reason = None;
            self.save(automation, now_ms(), Some(&expected))
        })
    }

    /// Pauses the enabled automations of an archived conversation. Ones the
    /// user paused or that wait for confirmation keep their reason. Returns
    /// how many were paused.
    pub fn archive_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<usize, ServiceError> {
        self.with_reviews(|reviews| {
            for task in self.list_for(conversation_id)? {
                reviews.revoke(task.id);
                self.worker.cancel_automation(task.id);
            }
            let paused =
                self.store.set_archived(conversation_id, true, now_ms())?;
            self.worker.wake();
            Ok(paused)
        })
    }

    /// Resumes only what archiving paused. Occurrences during the archive
    /// are not caught up. Returns how many were resumed.
    pub fn unarchive_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<usize, ServiceError> {
        let resumed =
            self.store.set_archived(conversation_id, false, now_ms())?;
        self.worker.wake();
        Ok(resumed)
    }

    fn save(
        &self,
        mut automation: Automation,
        now: i64,
        expected: Option<&Automation>,
    ) -> Result<Automation, ServiceError> {
        // `enabled` and `paused_reason` always agree.
        if automation.enabled {
            automation.paused_reason = None;
        } else if automation.paused_reason.is_none() {
            automation.paused_reason = Some(PausedReason::User);
        }
        automation.next_run_at_ms = if automation.enabled {
            automation.trigger.next_after(now)?
        } else {
            None
        };
        automation.updated_at_ms = expected
            .map_or(now, |old| now.max(old.updated_at_ms.saturating_add(1)));
        if let Some(previous) = expected {
            return self.replace(previous, automation);
        }
        self.store.save(&automation)?;
        self.worker.wake();
        Ok(automation)
    }

    pub fn delete(&self, id: AutomationId) -> Result<(), ServiceError> {
        self.with_reviews(|reviews| {
            reviews.revoke(id);
            if self.store.delete(id)? {
                self.worker.cancel_automation(id);
                Ok(())
            } else {
                Err(ServiceError::NotFound)
            }
        })
    }

    /// Removes every automation of a deleted conversation. Runs in progress
    /// are cancelled first.
    pub fn delete_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<(), ServiceError> {
        for automation in self.list_for(conversation_id)? {
            self.delete(automation.id)?;
        }
        Ok(())
    }

    /// Returns false if the run had already ended.
    pub fn cancel(&self, run_id: RunId) -> bool {
        self.with_reviews(|reviews| {
            if let Some(id) = reviews
                .trials
                .iter()
                .find_map(|(id, run)| (run.run == run_id).then_some(*id))
            {
                reviews.revoke(id);
            }
            let revoked=self.store.cancel_trial(run_id).unwrap_or_else(|error|{
                tracing::warn!(%error,%run_id,"cannot persist trial cancellation");
                false
            });
            self.worker.cancel(run_id)||revoked
        })
    }

    /// Manual runs and retries share the same authorization boundary.
    pub fn run_now(&self, id: AutomationId) -> Result<Run, ServiceError> {
        self.retry_run(id)
    }

    /// Retries an already-confirmed automation once now without touching its
    /// schedule or pause reason. Unconfirmed definitions are rejected so an
    /// old failed result card cannot execute or auto-confirm an edited prompt.
    pub fn retry_run(&self, id: AutomationId) -> Result<Run, ServiceError> {
        self.dispatch(id, None)
    }

    /// A failure card can only retry within its original grant period.
    pub fn retry_result(
        &self,
        id: AutomationId,
        run: RunId,
    ) -> Result<Run, ServiceError> {
        self.dispatch(id, Some(run))
    }

    fn dispatch(
        &self,
        id: AutomationId,
        source: Option<RunId>,
    ) -> Result<Run, ServiceError> {
        self.with_reviews(|_| {
            let automation = self.get(id)?;
            match automation.paused_reason {
                Some(PausedReason::Archived) => {
                    return Err(ServiceError::Invalid("archived"));
                }
                Some(PausedReason::User | PausedReason::Unconfirmed) => {
                    return Err(ServiceError::NotVerified);
                }
                None => {}
            }
            if !self.worker.is_active() {
                return Err(StartError::SignedOut.into());
            }
            if !automation.enabled
                || !automation.authorized(self.worker.account_key().as_deref())
            {
                return Err(ServiceError::NotVerified);
            }
            if let Some(run) = source {
                let grant = automation
                    .grant
                    .as_ref()
                    .ok_or(ServiceError::NotVerified)?;
                if !self.store.retryable(id, run, grant.retry_floor)? {
                    return Err(ServiceError::NotVerified);
                }
            }
            Ok(self.worker.run_now(&automation)?)
        })
    }

    pub fn list(&self) -> Result<Vec<Automation>, ServiceError> {
        Ok(self.store.list()?)
    }

    /// Automations created in `conversation_id`.
    pub fn list_for(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<Automation>, ServiceError> {
        Ok(self.store.list_for(conversation_id)?)
    }

    pub fn get(&self, id: AutomationId) -> Result<Automation, ServiceError> {
        self.store.get(id)?.ok_or(ServiceError::NotFound)
    }

    /// Newest first.
    pub fn history(
        &self,
        id: AutomationId,
        limit: usize,
    ) -> Result<Vec<Run>, ServiceError> {
        Ok(self.store.runs_for(id, limit)?)
    }

    pub fn run(&self, run_id: RunId) -> Result<Option<Run>, ServiceError> {
        Ok(self.store.run(run_id)?)
    }
}

fn validate_trigger(
    trigger: crate::schedule::TriggerSpec,
    now: i64,
) -> Result<(), ServiceError> {
    if trigger.next_after(now)?.is_none() {
        return Err(ServiceError::Invalid("schedule has no future occurrence"));
    }
    Ok(())
}

fn validate(input: &AutomationInput) -> Result<(), ServiceError> {
    let text = match &input.action {
        Action::AgentTask { prompt } => prompt,
        Action::Reminder { text } => text,
    };
    if input.title.trim().is_empty() {
        return Err(ServiceError::Invalid("title is empty"));
    }
    if text.trim().is_empty() {
        return Err(ServiceError::Invalid("prompt or reminder text is empty"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
