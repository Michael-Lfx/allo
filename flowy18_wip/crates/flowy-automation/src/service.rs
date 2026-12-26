//! The single entry point used by the model tools (create and manage) and the
//! automation page (view, edit, pause, delete).

use std::sync::Arc;

use crate::model::{
    Action, Automation, AutomationId, AutomationInput, Grant, PausedReason,
    Run, RunId, RunStatus, now_ms,
};
use crate::schedule::ScheduleError;
use crate::store::{AutomationStore, StoreError};
use crate::worker::{StartError, Worker};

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
    /// An agent task cannot be confirmed before a test run of its current
    /// definition has succeeded.
    #[error(
        "the automation has no successful test run of its current definition; run it once with a test run and fix it until it succeeds"
    )]
    NotVerified,
    #[error(transparent)]
    Start(#[from] StartError),
}

pub struct AutomationService {
    store: Arc<AutomationStore>,
    worker: Worker,
}

impl std::fmt::Debug for AutomationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AutomationService")
    }
}

impl AutomationService {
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

    pub const fn new(store: Arc<AutomationStore>, worker: Worker) -> Self {
        Self { store, worker }
    }

    /// Monotonic counter bumped whenever any automation run changes state.
    #[must_use]
    pub fn runs_revision(&self) -> u64 {
        self.store.runs_revision()
    }

    /// The worker only runs automations while the user is signed in. Signing
    /// out cancels runs in progress.
    pub fn set_signed_in(&self, signed_in: bool) {
        if signed_in {
            self.worker.resume();
        } else {
            self.worker.pause();
        }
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
    /// `confirm`. It never runs before that.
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
        let grant =
            confirmed.then(|| Grant::confirm(&input.action, input.access, now));
        let automation = Automation {
            id: AutomationId::generate(),
            conversation_id: conversation_id.to_owned(),
            title: input.title.trim().to_owned(),
            action: input.action,
            trigger: input.trigger,
            access: input.access,
            enabled: confirmed,
            paused_reason: (!confirmed).then_some(PausedReason::Unconfirmed),
            grant,
            next_run_at_ms: None,
            created_at_ms: now,
            updated_at_ms: now,
            context_scope_json: context_scope_json.map(str::to_owned),
        };
        self.save(automation, now)
    }

    /// Changing the prompt, reminder text or access invalidates the grant:
    /// the automation pauses until `confirm`. Other edits keep it as it was.
    pub fn update(
        &self,
        id: AutomationId,
        input: AutomationInput,
    ) -> Result<Automation, ServiceError> {
        validate(&input)?;
        let now = now_ms();
        validate_trigger(input.trigger, now)?;
        let current = self.get(id)?;
        let covered = current
            .grant
            .as_ref()
            .is_some_and(|grant| grant.covers(&input.action, input.access));
        let mut automation = Automation {
            title: input.title.trim().to_owned(),
            action: input.action,
            trigger: input.trigger,
            access: input.access,
            ..current
        };
        if !covered {
            automation.enabled = false;
            automation.paused_reason = Some(PausedReason::Unconfirmed);
        }
        self.save(automation, now)
    }

    /// The user confirms the automation as it is now: the grant is saved
    /// again and, if it was waiting for this, it starts running.
    pub fn confirm(
        &self,
        id: AutomationId,
    ) -> Result<Automation, ServiceError> {
        let now = now_ms();
        let mut automation = self.get(id)?;
        // Confirming is what starts scheduled runs, so an agent task that
        // is still waiting for its first confirmation must have passed a
        // test run of its current definition.
        if automation.paused_reason == Some(PausedReason::Unconfirmed)
            && !self.is_verified(&automation)?
        {
            return Err(ServiceError::NotVerified);
        }
        automation.grant =
            Some(Grant::confirm(&automation.action, automation.access, now));
        if automation.paused_reason == Some(PausedReason::Unconfirmed) {
            automation.enabled = true;
            automation.paused_reason = None;
        }
        self.save(automation, now)
    }

    /// Confirms an automation that is still waiting for its first
    /// confirmation once its current definition has a successful test run.
    /// Returns `None` when there was nothing to do: it is not waiting, or it
    /// has not been verified (yet). Called by the host after a test run ends,
    /// so the user does not have to confirm by hand.
    pub fn confirm_if_verified(
        &self,
        id: AutomationId,
    ) -> Result<Option<Automation>, ServiceError> {
        let automation = self.get(id)?;
        if automation.paused_reason != Some(PausedReason::Unconfirmed) {
            return Ok(None);
        }
        match self.confirm(id) {
            Ok(confirmed) => Ok(Some(confirmed)),
            Err(ServiceError::NotVerified) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether the automation's current definition has been tested. A
    /// reminder is fixed text and needs no test. An agent task needs its
    /// newest run to have succeeded, and that run to have started after the
    /// definition last changed.
    fn is_verified(
        &self,
        automation: &Automation,
    ) -> Result<bool, ServiceError> {
        if matches!(automation.action, Action::Reminder { .. }) {
            return Ok(true);
        }
        Ok(self
            .store
            .runs_for(automation.id, 1)?
            .first()
            .is_some_and(|run| {
                run.status == RunStatus::Succeeded
                    && run.created_at_ms >= automation.updated_at_ms
            }))
    }

    pub fn pause(&self, id: AutomationId) -> Result<Automation, ServiceError> {
        let mut automation = self.get(id)?;
        // Pausing something already paused changes nothing. It must not
        // touch `updated_at_ms`, which marks when the definition changed.
        if !automation.enabled {
            return Ok(automation);
        }
        automation.enabled = false;
        automation.paused_reason = Some(PausedReason::User);
        self.save(automation, now_ms())
    }

    /// Missed occurrences while paused are not caught up. An automation that
    /// is waiting for confirmation is resumed with `confirm`, not here.
    pub fn resume(&self, id: AutomationId) -> Result<Automation, ServiceError> {
        let mut automation = self.get(id)?;
        if automation.paused_reason == Some(PausedReason::Unconfirmed) {
            return Err(ServiceError::Invalid(
                "automation needs to be confirmed again",
            ));
        }
        automation.enabled = true;
        automation.paused_reason = None;
        self.save(automation, now_ms())
    }

    /// Pauses the enabled automations of an archived conversation. Ones the
    /// user paused or that wait for confirmation keep their reason. Returns
    /// how many were paused.
    pub fn archive_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<usize, ServiceError> {
        let mut paused = 0;
        for mut automation in self.list_for(conversation_id)? {
            if !automation.enabled {
                continue;
            }
            automation.enabled = false;
            automation.paused_reason = Some(PausedReason::Archived);
            self.save(automation, now_ms())?;
            paused += 1;
        }
        Ok(paused)
    }

    /// Resumes only what archiving paused. Occurrences during the archive
    /// are not caught up. Returns how many were resumed.
    pub fn unarchive_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<usize, ServiceError> {
        let mut resumed = 0;
        for mut automation in self.list_for(conversation_id)? {
            if automation.paused_reason != Some(PausedReason::Archived) {
                continue;
            }
            automation.enabled = true;
            automation.paused_reason = None;
            self.save(automation, now_ms())?;
            resumed += 1;
        }
        Ok(resumed)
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
        if self.store.delete(id)? {
            self.worker.cancel_automation(id);
            Ok(())
        } else {
            Err(ServiceError::NotFound)
        }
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
        self.worker.cancel(run_id)
    }

    /// Runs the automation once now, e.g. to test it right after creating
    /// it. Paused automations can be run too; the schedule is unchanged.
    /// Archived automations are refused.
    pub fn run_now(&self, id: AutomationId) -> Result<Run, ServiceError> {
        let automation = self.get(id)?;
        if automation.paused_reason == Some(PausedReason::Archived) {
            return Err(ServiceError::Invalid("archived"));
        }
        Ok(self.worker.run_now(&automation)?)
    }

    /// Retries an already-confirmed automation once now without touching its
    /// schedule or pause reason. Unconfirmed definitions are rejected so an
    /// old failed result card cannot execute or auto-confirm an edited prompt.
    pub fn retry_run(&self, id: AutomationId) -> Result<Run, ServiceError> {
        let automation = self.get(id)?;
        match automation.paused_reason {
            Some(PausedReason::Unconfirmed) => {
                return Err(ServiceError::NotVerified);
            }
            Some(PausedReason::Archived) => {
                return Err(ServiceError::Invalid("archived"));
            }
            None | Some(PausedReason::User) => {}
        }
        Ok(self.worker.run_now(&automation)?)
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
