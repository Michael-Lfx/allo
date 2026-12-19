//! Shared test helpers for `flowy-agent-core` engine unit and integration tests.

#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "shared test module compiled across unit (#[cfg(test)]) and integration targets with differing lint fulfillment"
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use flowy_agent_core::engine::{EngineConfig, TurnObserver};
use flowy_agent_core::loop_runner::{LoopOutcome, ModelRoute};
use flowy_agent_core::session::DeliveryCommit;
use flowy_agent_core::tools::ToolRegistry;
use rpi_agent::StreamFn;
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, DoneReason, StopReason,
};

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("build-test")
            .join(format!(
                "engine-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
pub struct Recorder {
    pub text: Mutex<String>,
    pub reasoning: Mutex<String>,
    pub finished: Mutex<Vec<LoopOutcome>>,
    pub storage_errors: Mutex<usize>,
    pub deliveries: Mutex<Vec<DeliveryCommit>>,
    pub saving_files: Mutex<usize>,
    pub delivery_failures: Mutex<usize>,
}

impl TurnObserver for Recorder {
    fn text(&self, _session: &str, delta: &str) {
        self.text.lock().unwrap().push_str(delta);
    }
    fn reasoning(&self, _session: &str, delta: &str) {
        self.reasoning.lock().unwrap().push_str(delta);
    }
    fn finished(&self, _session: &str, outcome: LoopOutcome) {
        self.finished.lock().unwrap().push(outcome);
    }
    fn storage_error(&self, _session: &str) {
        *self.storage_errors.lock().unwrap() += 1;
    }
    fn delivery_committed(&self, commit: &DeliveryCommit) {
        self.deliveries.lock().unwrap().push(commit.clone());
    }
    fn saving_files(&self, _session: &str) {
        *self.saving_files.lock().unwrap() += 1;
    }
    fn delivery_failed(&self, _commit: &DeliveryCommit, _error: &str) {
        *self.delivery_failures.lock().unwrap() += 1;
    }
}

pub fn config() -> EngineConfig {
    EngineConfig {
        route: ModelRoute {
            provider: "flowy".into(),
            model: "m".into(),
            base_url: "https://example.invalid".into(),
            ..ModelRoute::default()
        },
        api_key: Some("token".into()),
        system: "be brief".into(),
        registry: ToolRegistry::new(),
        cwd: None,
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
    }
}

pub fn text_stream(text: &'static str) -> StreamFn {
    rpi_agent::stream_fn(move |model, _, _| {
        let mut message = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        message.content = vec![rpi_ai::types::Content::text(text)];
        message.stop_reason = StopReason::Stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(message.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::TextDelta {
                    content_index: 0,
                    delta: text.into(),
                    partial: Arc::new(message.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message,
                })
                .await;
        });
        consumer
    })
}
