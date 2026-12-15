//! Validate Home Office writes before a durable commit can be replayed.
use std::path::PathBuf;
use std::sync::Arc;

use super::terminal_gate::{TerminalGateInput, evaluate_terminal_gate};
use crate::handle::{HostState, lock};
use flowy_agent_core::{
    DeliveryCommit, DeliveryCommitter, Engine, LoopOutcome, Message,
};

use super::DELIVERY_GATE_REJECTED as REJECTED;

pub(super) struct CheckedDelivery {
    pub inner: Arc<dyn DeliveryCommitter>,
    pub engine: Arc<Engine>,
    pub state: Arc<HostState>,
    pub cwd: PathBuf,
    pub output: PathBuf,
    pub task: String,
    pub writes: Vec<String>,
    pub intents: crate::publish_tool::StagedIntentLog,
}

#[async_trait::async_trait]
impl DeliveryCommitter for CheckedDelivery {
    fn dependency(&self) -> Option<flowy_agent_core::DeliveryDependency> {
        self.inner.dependency()
    }

    async fn validate_staged(
        &self,
        id: &str,
        sub: &str,
        messages: &[Message],
    ) -> Result<(), String> {
        let mut record = self.engine.session(id).ok_or(REJECTED)?;
        record.messages.extend_from_slice(messages);
        let state = Arc::clone(&self.state);
        let (id, sub) = (id.to_owned(), sub.to_owned());
        let (cwd, output) = (self.cwd.clone(), self.output.clone());
        let (task, writes) = (self.task.clone(), self.writes.clone());
        let staged = lock(&self.intents).clone();
        tokio::task::spawn_blocking(move || {
            // A staged receipt must still represent the same bytes, even
            // when another report on that path was issued after staging.
            for (_, raw, digest) in &staged {
                let path = std::path::Path::new(raw);
                if crate::handle::work::is_deterministic_office_extension(path)
                    && !crate::verify::report_binding::compute_host_verified_digest(path)
                        .is_ok_and(|v| v.to_hex().eq_ignore_ascii_case(digest))
                {
                    return Err(REJECTED.to_owned());
                }
            }
            let verdict = evaluate_terminal_gate(TerminalGateInput {
                state: &state, record: Some(record), staged: Some(&staged), session_id: &id,
                pool_task_id: &task, cwd: &cwd, dependency_staging_output: Some(&output),
                expected_sub: Some(&sub), expected_write_paths_for_post: &writes,
                dep_superseded: false, outcome: &Ok(LoopOutcome::Completed),
                live_delivery_failed: false, live_verified_passed: None,
            });
            if verdict.office_unverified_blocked { Err(REJECTED.to_owned()) } else { Ok(()) }
        }).await.map_err(|_| REJECTED.to_owned())?
    }

    async fn commit(&self, commit: &DeliveryCommit) -> Result<(), String> {
        self.inner.commit(commit).await
    }
}
