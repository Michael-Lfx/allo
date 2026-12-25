//! The one seam between the worker and the agent.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::watch;

use crate::model::{Automation, Run, RunId};

pub type RunFuture<'a> = Pin<Box<dyn Future<Output = RunReport> + Send + 'a>>;

/// Resolves to whether the result was written back to the conversation.
pub type DeliverFuture<'a> = Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Succeeded,
    Partial,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunReport {
    /// Worker that executed the run, if one was created.
    pub work_id: Option<String>,
    pub outcome: RunOutcome,
    /// What the run produced. Kept on the run record and written back to the
    /// conversation after the run ends.
    pub output: Option<String>,
}

impl RunReport {
    pub const fn new(work_id: Option<String>, outcome: RunOutcome) -> Self {
        Self {
            work_id,
            outcome,
            output: None,
        }
    }
}

/// Runs one automation.
///
/// An `AgentTask` is one independent agent run that sees only the task's own
/// prompt, never the owning conversation's history. A `Reminder` posts to the
/// conversation directly. The executor watches `cancel` and stops the run
/// when it fires.
pub trait RunExecutor: Send + Sync {
    /// Stable host identity, independent of conversation and model selection.
    fn account_key(&self) -> Option<String>;

    /// A temporarily unavailable host leaves the occurrence due.
    fn is_ready(&self, _automation: &Automation) -> bool {
        true
    }

    fn run<'a>(
        &'a self,
        automation: &'a Automation,
        run_id: RunId,
        cancel: CancelToken,
    ) -> RunFuture<'a>;

    /// Called once after a run has ended and been saved. Writes the result
    /// back to the owning conversation and returns true when it did, so the
    /// worker records the delivery time. The default delivers nothing.
    fn deliver<'a>(
        &'a self,
        _automation: &'a Automation,
        _run: &'a Run,
    ) -> DeliverFuture<'a> {
        Box::pin(async { false })
    }
}

#[derive(Clone, Debug)]
pub struct CancelToken(Arc<watch::Sender<bool>>);

impl Default for CancelToken {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(false)))
    }
}

impl CancelToken {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once `cancel` has been called.
    pub async fn cancelled(&self) {
        let mut receiver = self.0.subscribe();
        // The sender lives in `self`, so this only returns after a cancel.
        let _ = receiver.wait_for(|cancelled| *cancelled).await;
    }
}
