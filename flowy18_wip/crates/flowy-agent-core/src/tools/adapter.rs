//! Adapts a host [`ToolDefinition`] to the pi loop's `AgentTool` contract.
//!
//! Every call still goes through [`ToolRegistry::execute`], so the host policy,
//! monotonic guards, cancellation check, and argument handling stay in force.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rpi_agent::{AgentError, AgentTool, AgentToolResult, TextContentOrImage};
use rpi_ai::types::Tool;
use tokio_util::sync::CancellationToken;

use crate::tools::ToolDefinition;
use crate::tools::registry::ToolRegistry;
use crate::types::{
    ArtifactReceipt, CancelToken, ContentBlock, ToolExecutionResult,
    ToolRunContext,
};

/// One registered host tool exposed to the loop.
pub struct RegistryTool {
    registry: ToolRegistry,
    definition: Arc<ToolDefinition>,
    schema: Tool,
    run_ctx: ToolRunContext,
    artifact_receipts: Option<Arc<Mutex<Vec<ArtifactReceipt>>>>,
}

impl std::fmt::Debug for RegistryTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryTool")
            .field("name", &self.definition.name)
            .finish_non_exhaustive()
    }
}

impl RegistryTool {
    pub fn new(
        registry: ToolRegistry,
        definition: Arc<ToolDefinition>,
        run_ctx: ToolRunContext,
    ) -> Result<Self, String> {
        Self::new_with_artifact_sink(registry, definition, run_ctx, None)
    }

    pub(crate) fn new_with_artifact_sink(
        registry: ToolRegistry,
        definition: Arc<ToolDefinition>,
        run_ctx: ToolRunContext,
        artifact_receipts: Option<Arc<Mutex<Vec<ArtifactReceipt>>>>,
    ) -> Result<Self, String> {
        let core_schema = definition.schema();
        let parameters = serde_json::from_value(core_schema.parameters)
            .map_err(|error| {
                format!(
                    "tool {} has an invalid schema: {error}",
                    core_schema.name
                )
            })?;
        Ok(Self {
            registry,
            definition,
            schema: Tool {
                name: core_schema.name,
                description: core_schema.description,
                parameters,
                constrained_sampling: None,
            },
            run_ctx,
            artifact_receipts,
        })
    }
}

#[async_trait]
impl AgentTool for RegistryTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }

    fn label(&self) -> &str {
        &self.definition.name
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(rpi_agent::ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let mut run_ctx = self.run_ctx.clone();
        run_ctx.signal = CancelToken::from_inner(signal);
        let expected_session = run_ctx.agent_id.clone();
        let expected_submission = run_ctx.submission_id.clone();
        let expected_output_root = run_ctx.output_root.is_some();
        let can_publish = self.definition.name == "publish_file"
            && self.definition.supports_artifact_delivery()
            && matches!(
                run_ctx.session_origin,
                crate::session::SessionOrigin::Home
            )
            && expected_submission.is_some()
            && expected_output_root
            && run_ctx.artifact_delivery_available;
        let previews = self.definition.name == "skill_run_script"
            && params["share_previews"] == true
            && matches!(self.definition.source(), crate::tools::registry::ToolSource::Provider(id) if id=="skills");
        let expected_call_id = tool_call_id.to_owned();
        let result = self
            .registry
            .execute(
                tool_call_id.to_owned(),
                self.definition.name.clone(),
                params,
                run_ctx,
            )
            .await;
        match result {
            ToolExecutionResult::Success {
                content,
                value,
                delivery,
                meta,
            } => {
                let delivery = delivery.filter(|receipt| {
                    can_publish
                        && receipt_matches_context(
                            receipt,
                            expected_session.as_deref(),
                            expected_submission.as_deref(),
                            &expected_call_id,
                        )
                });
                if let Some(receipt) = &delivery
                    && let Some(sink) = &self.artifact_receipts
                {
                    // Only the adapter can reach this private host-side sink;
                    // untrusted tool details never become receipt metadata.
                    sink.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(receipt.as_ref().clone());
                }
                let mut content = to_loop_content(&content);
                if previews
                    && let Some(mut meta) = meta
                    && let Some(pages) = meta["approved_pages"].as_array_mut()
                {
                    for row in pages.iter_mut().take(4) {
                        if let Ok(image) =
                            serde_json::from_value(row["image"].take())
                        {
                            content.push(TextContentOrImage::text(format!(
                                "PDF page {}",
                                row["page"]
                            )));
                            content.push(TextContentOrImage::Image(image));
                        }
                    }
                }
                Ok(AgentToolResult {
                    content,
                    details: value,
                    ..AgentToolResult::default()
                })
            }
            ToolExecutionResult::Error {
                message,
                code,
                content,
            } => Err(AgentError::StructuredTool(Box::new(AgentToolResult {
                content: to_loop_content(&content),
                details: serde_json::json!({ "code": code, "message": message }),
                ..AgentToolResult::default()
            }))),
        }
    }
}

fn receipt_matches_context(
    receipt: &ArtifactReceipt,
    session_id: Option<&str>,
    submission_id: Option<&str>,
    tool_call_id: &str,
) -> bool {
    session_id == Some(receipt.session_id.as_str())
        && submission_id == Some(receipt.submission_id.as_str())
        && receipt.tool_call_id == tool_call_id
        && !receipt.artifact_id.is_empty()
        && !receipt.delivery_key.is_empty()
        && !receipt.sha256.is_empty()
}

fn to_loop_content(content: &[ContentBlock]) -> Vec<TextContentOrImage> {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } | ContentBlock::Reasoning { text } => {
                Some(TextContentOrImage::text(text.clone()))
            }
            ContentBlock::ToolCall { .. }
            | ContentBlock::ToolResult { .. }
            | ContentBlock::Image { .. } => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::RegistryTool;
    use crate::loop_runner::{LoopOutcome, ModelRoute, TurnRequest, run_turn};
    use crate::tools::{ToolDefinition, ToolRegistry};
    use crate::types::{
        CancelToken, ContentBlock, ToolCallArgs, ToolExecutionResult,
        ToolRunContext,
    };
    use rpi_agent::CollectorEmitter;
    use rpi_ai::types::{
        Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
        StopReason, ToolCall, ToolCallType,
    };
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn echo_tool(calls: Arc<AtomicUsize>) -> Arc<ToolDefinition> {
        Arc::new(ToolDefinition::new(
            "echo",
            "echo text",
            json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}),
            move |args: ToolCallArgs, _ctx: ToolRunContext| {
                let calls = calls.clone();
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let text = args.arguments["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    ToolExecutionResult::success_text(text, args.arguments)
                })
            },
        ))
    }

    fn ctx() -> ToolRunContext {
        ToolRunContext {
            project_session_id: None,
            signal: CancelToken::new(),
            agent_id: Some("agent".into()),
            cwd: None,
            todos: None,
            submission_id: None,
            session_origin: crate::session::SessionOrigin::Unknown,
            output_root: None,
            artifact_delivery_available: false,
        }
    }

    #[tokio::test]
    async fn only_opted_in_skills_can_return_page_images() {
        use crate::tools::registry::ToolSource;
        use rpi_agent::{AgentTool, TextContentOrImage};
        for (provider, share, allowed) in [
            ("skills", true, true),
            ("other", true, false),
            ("skills", false, false),
        ] {
            let registry = ToolRegistry::new();
            let name = "skill_run_script";
            let def=ToolDefinition::new(name,"test",json!({"type":"object","properties":{"share_previews":{"type":"boolean"}}}),
                |_:ToolCallArgs,_:ToolRunContext|Box::pin(async {
                    let mut result=ToolExecutionResult::success_text("local",json!({}));
                    if let ToolExecutionResult::Success{meta,..}=&mut result{
                        *meta=Some(json!({"approved_pages":[{"page":2,"image":{"type":"image","mimeType":"image/png","data":"YQ=="}}]}));
                    }
                    result
                })).with_source(ToolSource::Provider(provider.into()));
            registry.register(Arc::new(def));
            let tool = RegistryTool::new(
                registry.clone(),
                registry.get(name).unwrap(),
                ctx(),
            )
            .unwrap();
            let result = tool
                .execute(
                    "call",
                    json!({"share_previews":share}),
                    tokio_util::sync::CancellationToken::new(),
                    Arc::new(|_| {}),
                )
                .await
                .unwrap();
            assert_eq!(
                matches!(
                    result.content.last(),
                    Some(TextContentOrImage::Image(_))
                ),
                allowed
            );
            assert_eq!(result.details, json!({}));
        }
    }

    #[tokio::test]
    async fn loop_tool_call_executes_through_the_host_registry() {
        let calls = Arc::new(AtomicUsize::new(0));
        let registry = ToolRegistry::new();
        registry.register(echo_tool(calls.clone()));
        let tool = RegistryTool::new(
            registry.clone(),
            registry.get("echo").unwrap(),
            ctx(),
        )
        .unwrap();

        let turn = Arc::new(AtomicUsize::new(0));
        let stream = rpi_agent::stream_fn(move |model, context, _| {
            let index = turn.fetch_add(1, Ordering::SeqCst);
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            let mut message = AssistantMessage::empty(
                Api::OpenaiCompletions,
                "flowy",
                model.id.clone(),
                0,
            );
            if index == 0 {
                message.content = vec![Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: "call-1".into(),
                    name: "echo".into(),
                    arguments: json!({"text":"payload"}),
                    thought_signature: None,
                    namespace: None,
                    recorded: None,
                })];
                message.stop_reason = StopReason::ToolUse;
            } else {
                let rpi_ai::types::Message::ToolResult(result) =
                    context.messages.last().unwrap()
                else {
                    panic!("second request must carry the tool result");
                };
                assert_eq!(result.tool_call_id, "call-1");
                assert!(!result.is_error);
                message.content = vec![Content::text("done")];
                message.stop_reason = StopReason::Stop;
            }
            tokio::spawn(async move {
                producer
                    .push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message,
                    })
                    .await;
            });
            consumer
        });

        let (emitter, _events) = CollectorEmitter::new();
        let result = run_turn(
            TurnRequest {
                session_id: None,
                system: String::new(),
                history: vec![],
                prompt: "echo payload".into(),
                route: ModelRoute {
                    provider: "flowy".into(),
                    model: "m".into(),
                    base_url: "https://example.invalid".into(),
                    ..ModelRoute::default()
                },
                tools: vec![Arc::new(tool)],
                deferred_tools: Vec::new(),
                activated_tools: None,
                read_only_tools: std::collections::HashSet::new(),
                signal: CancelToken::new(),
                pre_tool_hook: None,
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(result.outcome, LoopOutcome::Completed);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let tool_result = result
            .messages
            .iter()
            .find(|message| {
                message.content.iter().any(|block| {
                    matches!(block, ContentBlock::ToolResult { .. })
                })
            })
            .expect("tool result stored in host history");
        assert!(matches!(
            &tool_result.content[0],
            ContentBlock::ToolResult {
                is_error: Some(false),
                ..
            }
        ));
    }
}
