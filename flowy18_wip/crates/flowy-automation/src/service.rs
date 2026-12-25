//! The single entry point used by the model tools (create and manage) and the
//! automation page (view, edit, pause, delete).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::model::{
    Action, Automation, AutomationId, AutomationInput, Grant, PausedReason,
    Run, RunId, RunStatus, now_ms,
};
use crate::schedule::ScheduleError;
use crate::store::{AutomationStore, StoreError};
use crate::worker::{StartError, Worker};

/// Ephemeral host capability. Never serialized into model input or run history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewCard(uuid::Uuid);

#[derive(Default)]
struct Reviews {
    cards: HashMap<AutomationId, (ReviewCard, String)>,
    trials: HashMap<AutomationId, RunId>,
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
    reviews: Mutex<Reviews>,
}

impl std::fmt::Debug for AutomationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AutomationService")
    }
}

impl AutomationService {
    pub fn new(store: Arc<AutomationStore>, worker: Worker) -> Self {
        Self {
            store,
            worker,
            reviews: Mutex::default(),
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
                    self.save(task, now_ms())?;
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
            for mut task in self.list()? {
                if task.enabled || task.grant.is_some() {
                    task.enabled = false;
                    task.paused_reason = Some(PausedReason::Unconfirmed);
                    task.grant = None;
                    self.save(task, now_ms())?;
                }
            }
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

    fn refresh_retry_floor(
        &self,
        task: &mut Automation,
    ) -> Result<(), ServiceError> {
        if !task.authorized(self.worker.account_key().as_deref()) {
            return Err(ServiceError::NotVerified);
        }
        if let Some(grant) = &mut task.grant {
            grant.retry_floor = self.store.retry_floor()?;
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
            self.save(automation, now)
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
            let covered = current.action == input.action
                && current.access == input.access
                && current.trigger == input.trigger;
            let mut automation = Automation {
                title: input.title.trim().to_owned(),
                action: input.action,
                trigger: input.trigger,
                access: input.access,
                ..current
            };
            if !covered {
                reviews.revoke(id);
                self.worker.cancel_automation(id);
                automation.grant = None;
                automation.enabled = false;
                automation.paused_reason = Some(PausedReason::Unconfirmed);
            }
            self.save(automation, now)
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
            if let Some(run_id) = reviews.trials.get(&shown.id) {
                let run = self.run(*run_id).ok()??;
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
            let entry = reviews.cards.entry(shown.id).or_insert_with(|| {
                (ReviewCard(uuid::Uuid::now_v7()), key.clone())
            });
            (entry.1 == key).then_some(entry.0)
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
            if reviews.cards.get(&id) != Some(&(card, key.clone()))
                || reviews.trials.contains_key(&id)
                || task.owner_key.as_ref().is_some_and(|owner| owner != &key)
                || task.paused_reason != Some(PausedReason::Unconfirmed)
            {
                return Err(ServiceError::NotVerified);
            }
            reviews.cards.remove(&id);
            validate_trigger(task.trigger, now_ms())?;
            if task.owner_key.is_none() {
                task.owner_key = Some(key);
                self.store.save(&task)?;
            }
            if matches!(task.action, Action::Reminder { .. }) {
                self.enable(task, None)?;
                return Ok(None);
            }
            let run = self.worker.run_now(&task)?;
            reviews.trials.insert(id, run.id);
            Ok(Some(run))
        })
    }

    fn enable(
        &self,
        mut task: Automation,
        trial_run_id: Option<RunId>,
    ) -> Result<Automation, ServiceError> {
        let now = now_ms();
        validate_trigger(task.trigger, now)?;
        task.grant = Some(Grant {
            trial_run_id,
            ..Grant::confirm(&task.action, task.access, now)
        });
        self.refresh_retry_floor(&mut task)?;
        task.enabled = true;
        self.save(task, now)
    }

    /// Never infer authorization from timestamps, the most recent run or
    /// redelivery after restart. Only the exact live trial can be consumed.
    pub fn finish_trial(
        &self,
        id: AutomationId,
        run_id: RunId,
    ) -> Result<Option<Automation>, ServiceError> {
        self.with_reviews(|reviews| {
            if reviews.trials.get(&id) != Some(&run_id) {
                return Ok(None);
            }
            let Some(run) = self.run(run_id)? else {
                return Ok(None);
            };
            if !run.status.is_final() {
                return Ok(None);
            }
            reviews.revoke(id);
            let task = self.get(id)?;
            if run.status != RunStatus::Succeeded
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
            reviews.revoke(id);
            // Pausing something already paused changes nothing. It must not
            // touch `updated_at_ms`, which marks when the definition changed.
            if !automation.enabled {
                self.worker.cancel_automation(id);
                return Ok(automation);
            }
            automation.enabled = false;
            automation.paused_reason = Some(PausedReason::User);
            let paused = self.save(automation, now_ms())?;
            self.worker.cancel_automation(id);
            Ok(paused)
        })
    }

    /// Missed occurrences while paused are not caught up. An automation that
    /// is waiting for confirmation is resumed with `approve`, not here.
    pub fn resume(&self, id: AutomationId) -> Result<Automation, ServiceError> {
        self.with_reviews(|_| {
            let mut automation = self.get(id)?;
            if automation.paused_reason != Some(PausedReason::User) {
                return Err(ServiceError::Invalid(
                    "automation needs to be confirmed again",
                ));
            }
            self.refresh_retry_floor(&mut automation)?;
            automation.enabled = true;
            automation.paused_reason = None;
            self.save(automation, now_ms())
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
            let mut paused = 0;
            for mut automation in self.list_for(conversation_id)? {
                reviews.revoke(automation.id);
                self.worker.cancel_automation(automation.id);
                if !automation.enabled {
                    continue;
                }
                automation.enabled = false;
                automation.paused_reason = Some(PausedReason::Archived);
                self.save(automation, now_ms())?;
                paused += 1;
            }
            Ok(paused)
        })
    }

    /// Resumes only what archiving paused. Occurrences during the archive
    /// are not caught up. Returns how many were resumed.
    pub fn unarchive_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<usize, ServiceError> {
        self.with_reviews(|_| {
            let mut resumed = 0;
            for mut automation in self.list_for(conversation_id)? {
                if automation.paused_reason != Some(PausedReason::Archived) {
                    continue;
                }
                self.refresh_retry_floor(&mut automation)?;
                automation.enabled = true;
                automation.paused_reason = None;
                self.save(automation, now_ms())?;
                resumed += 1;
            }
            Ok(resumed)
        })
    }

    fn save(
        &self,
        mut automation: Automation,
        now: i64,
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
        automation.updated_at_ms = now;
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
                .find_map(|(id, run)| (*run == run_id).then_some(*id))
            {
                reviews.revoke(id);
            }
            self.worker.cancel(run_id)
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
