//! Shared offline eval fixtures: `RuntimeStore` inspection, child-work
//! settling waiters, disambiguation option parsing, scripted `ModelProvider`,
//! and local skill fixture builders.

#![expect(clippy::expect_used, reason = "integration test harness helpers")]

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use flowy_agent::{AgentHandle, ChildWorkState, InstallOrigin, InstalledSkill};
use flowy_agent_core::{
    ModelEventStream, ModelProvider, ModelRequest, ModelRoute,
    ModelStreamEvent, ProviderError, model_event_stream,
};
use flowy_agent_store::{BootId, HostImmutableConfig, RuntimeStore};
use serde_json::Value;

use crate::common::wait_until;

pub fn open_runtime_store(data_root: &Path) -> RuntimeStore {
    RuntimeStore::open(
        data_root.join("runtime.sqlite"),
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("reopen runtime.sqlite")
}

pub const fn is_terminal_child_state(state: ChildWorkState) -> bool {
    !matches!(
        state,
        ChildWorkState::Idle
            | ChildWorkState::Running
            | ChildWorkState::Queued
            | ChildWorkState::Retrying
            | ChildWorkState::Verifying
            | ChildWorkState::Stopping
    )
}

pub fn wait_all_children_settled(
    handle: &AgentHandle,
    router_id: &str,
    expected_count: usize,
    msg: &str,
) {
    wait_all_children_settled_with_timeout(
        handle,
        router_id,
        expected_count,
        msg,
        Duration::from_secs(10),
    );
}

pub fn wait_all_children_settled_with_timeout(
    handle: &AgentHandle,
    router_id: &str,
    expected_count: usize,
    msg: &str,
    timeout: Duration,
) {
    wait_until(
        timeout,
        || {
            let children = handle.child_works(router_id);
            children.len() == expected_count
                && children.iter().all(|w| is_terminal_child_state(w.state))
        },
        msg,
    );
}

pub fn extract_disambig_candidates(tool_result: &str) -> Option<Vec<Value>> {
    if !tool_result.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE") {
        return None;
    }
    let json_start = tool_result.find('{')?;
    let payload: Value =
        serde_json::from_str(&tool_result[json_start..]).ok()?;
    payload.get("candidates")?.as_array().cloned()
}

pub fn installed_eval_skill(skill_root: &Path) -> InstalledSkill {
    let skill_path = skill_root.join("SKILL.md");
    std::fs::create_dir_all(skill_root).expect("create eval skill root");
    std::fs::write(&skill_path, "# Eval Skill\nRead-only instructions.\n")
        .expect("write eval SKILL.md");
    InstalledSkill {
        id: flowy_skills::parse_skill_id(
            "eval",
            "eval-readonly-skill",
            "1.0.0",
        )
        .expect("valid skill id"),
        name: "eval-readonly-skill".to_owned(),
        description: "Deterministic eval skill".to_owned(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: skill_root.to_path_buf(),
        skill_path,
        content: "# Eval Skill\nRead-only instructions.\n".to_owned(),
        auto_invoke: true,
        scripts_enabled: true,
        origin: InstallOrigin::Local,
        latest_version: None,
    }
}

pub fn eval_model_route() -> ModelRoute {
    ModelRoute {
        provider: "eval-fake-provider".to_owned(),
        model: "eval-fake-model".to_owned(),
        base_url: "https://offline.invalid/v1".to_owned(),
        context_window: 128_000,
        max_tokens: 4_096,
        ..ModelRoute::default()
    }
}

#[derive(Clone, Debug)]
pub struct ScriptedToolReply {
    call_id: String,
    tool_name: String,
    arguments: Value,
}

impl ScriptedToolReply {
    pub fn new(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments: Value,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            arguments,
        }
    }
}

#[derive(Debug)]
pub struct ScriptedEvalProvider {
    queue: Mutex<VecDeque<ScriptedToolReply>>,
    calls: Mutex<usize>,
}

impl ScriptedEvalProvider {
    pub fn new(replies: Vec<ScriptedToolReply>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::from(replies)),
            calls: Mutex::new(0),
        })
    }

    pub fn call_count(&self) -> usize {
        *self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl ModelProvider for ScriptedEvalProvider {
    fn provider_name(&self) -> &'static str {
        "eval-fake-provider"
    }

    async fn stream_completion(
        &self,
        request: ModelRequest,
    ) -> Result<ModelEventStream, ProviderError> {
        if request.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        {
            let mut count = self
                .calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *count += 1;
        }
        let next = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        let events = if let Some(reply) = next {
            vec![
                Ok(ModelStreamEvent::ToolCallDelta {
                    call_id: reply.call_id,
                    name: reply.tool_name,
                    arguments_delta: reply.arguments.to_string(),
                }),
                Ok(ModelStreamEvent::Usage {
                    input_tokens: 512,
                    output_tokens: 32,
                    cached_input_tokens: 400,
                }),
                Ok(ModelStreamEvent::Completed {
                    stop_reason: "tool_use".to_owned(),
                }),
            ]
        } else {
            vec![
                Ok(ModelStreamEvent::TextDelta("done".to_owned())),
                Ok(ModelStreamEvent::Completed {
                    stop_reason: "stop".to_owned(),
                }),
            ]
        };
        Ok(model_event_stream(events))
    }
}
