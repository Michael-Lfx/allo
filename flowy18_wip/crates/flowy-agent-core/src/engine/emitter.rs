//! Lock-free streaming event adapter and cancellation trace recorder.
//!
//! Translates `rpi_agent` loop events into `TurnObserver` callbacks,
//! telemetry records, and `StopHandoffManifest` traces without touching
//! `Engine::inner`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use rpi_agent::{AgentEmitter, AgentEvent};
use rpi_ai::types::AssistantMessageEvent;

use crate::invocation_telemetry::TurnTelemetryCollector;
use crate::run_fence::PublishToken;
use crate::session::{ObjectVerifyState, SessionRecord, StopHandoffManifest};

use super::TurnObserver;

#[derive(Default)]
pub(super) struct CancelTrace {
    last_command: Option<String>,
    in_flight_tools: HashMap<String, (String, Option<String>)>,
    modified_files: Vec<String>,
    verified_effects: Vec<String>,
    verified_paths: Vec<String>,
}

impl CancelTrace {
    pub(super) fn record_tool_start(
        &mut self,
        call_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) {
        let target = args
            .get("path")
            .or_else(|| args.get("file_path"))
            .or_else(|| args.get("command"))
            .or_else(|| args.get("cmd"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| crate::loop_runner::log_preview(s, 120));
        let summary = match &target {
            Some(t) => format!("{name}: {t}"),
            None => name.to_owned(),
        };
        self.last_command = Some(summary);
        self.in_flight_tools
            .insert(call_id.to_owned(), (name.to_owned(), target));
    }

    pub(super) fn record_tool_end(
        &mut self,
        call_id: &str,
        name: &str,
        result_text: &str,
        is_error: bool,
        aborted: bool,
    ) {
        if aborted {
            // Preserve the interrupted entry in `in_flight_tools` so
            // `StopHandoffManifest.pending_checks` reports `interrupted:*`.
            return;
        }
        let entry = self.in_flight_tools.remove(call_id);
        if is_error {
            return;
        }
        let target = entry.and_then(|(_, target)| target);
        if matches!(
            name,
            "write_file"
                | "edit_file"
                | "create_deck"
                | "create_docx"
                | "create_xlsx"
                | "publish_file"
        ) && let Some(path) = target.as_ref()
        {
            if !self.modified_files.contains(path) {
                self.modified_files.push(path.clone());
            }
            let effect = format!("{name} -> {path}");
            if !self.verified_effects.contains(&effect) {
                self.verified_effects.push(effect);
            }
        } else if matches!(name, "verify_deck" | "verify_artifact") {
            let parsed =
                serde_json::from_str::<serde_json::Value>(result_text).ok();
            let passed = parsed
                .as_ref()
                .and_then(|val| val.get("ok"))
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if !passed {
                return;
            }
            let verified_path = parsed
                .as_ref()
                .and_then(|val| val.get("artifact"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(target);
            let effect = match &verified_path {
                Some(path) => format!("{name} ({path})"),
                None => name.to_owned(),
            };
            if !self.verified_effects.contains(&effect) {
                self.verified_effects.push(effect);
            }
            if let Some(path) = verified_path
                && !self.verified_paths.contains(&path)
            {
                self.verified_paths.push(path);
            }
        }
    }

    fn is_object_verified(&self, obj: &crate::session::TrackedObject) -> bool {
        if matches!(
            obj.verify_state,
            ObjectVerifyState::Passed { .. }
                | ObjectVerifyState::Overridden { .. }
        ) {
            return true;
        }
        self.verified_paths.iter().any(|raw| {
            let path = Path::new(raw);
            if let Some(expected) = obj.filename.as_deref() {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
            } else {
                path.extension().and_then(|e| e.to_str()).is_some_and(
                    |actual| actual.eq_ignore_ascii_case(&obj.extension),
                )
            }
        })
    }

    pub(super) fn build_manifest(
        &self,
        record: &SessionRecord,
        prompt: &str,
    ) -> StopHandoffManifest {
        let input_revision = record
            .work_contract
            .as_ref()
            .map_or(0, |contract| contract.revision);
        let command_summary = self.last_command.clone().unwrap_or_else(|| {
            let trimmed = prompt.trim();
            if trimmed.is_empty() {
                "cancelled idle turn".to_owned()
            } else {
                crate::loop_runner::log_preview(trimmed, 160)
            }
        });
        let mut pending_checks: Vec<String> = self
            .in_flight_tools
            .values()
            .map(|(name, target)| match target {
                Some(t) => format!("interrupted:{name}:{t}"),
                None => format!("interrupted:{name}"),
            })
            .collect();
        pending_checks.sort();
        if let Some(contract) = &record.work_contract {
            for obj in contract.writable_deliverables() {
                if !self.is_object_verified(obj) {
                    pending_checks
                        .push(format!("unverified:{}", obj.display_label()));
                }
            }
        }
        let rollback_hint = if self.modified_files.is_empty() {
            "card.stop_rollback_none".to_owned()
        } else {
            "card.stop_rollback_modified".to_owned()
        };
        StopHandoffManifest {
            input_revision,
            command_summary,
            modified_files: self.modified_files.clone(),
            verified_effects: self.verified_effects.clone(),
            pending_checks,
            rollback_hint,
        }
    }
}

#[derive(Default)]
pub(super) struct TurnStreamTracker {
    pub(super) last_llm_streamed: String,
    segment_open: bool,
}

pub(super) struct EngineEmitter {
    pub(super) session: String,
    pub(super) observer: Arc<dyn TurnObserver>,
    pub(super) publisher: PublishToken,
    pub(super) trace: Option<Arc<Mutex<CancelTrace>>>,
    pub(super) telemetry: Option<Arc<TurnTelemetryCollector>>,
    pub(super) stream_tracker: Arc<Mutex<TurnStreamTracker>>,
}

impl AgentEmitter for EngineEmitter {
    fn emit(&self, event: AgentEvent) -> BoxFuture<'static, ()> {
        let session = self.session.clone();
        let observer = Arc::clone(&self.observer);
        let publisher = self.publisher.clone();
        let trace = self.trace.clone();
        let telemetry = self.telemetry.clone();
        let stream_tracker = Arc::clone(&self.stream_tracker);
        Box::pin(async move {
            if let Some(collector) = &telemetry {
                match &event {
                    AgentEvent::ToolExecutionStart {
                        tool_call_id,
                        tool_name,
                        ..
                    } => {
                        collector.record_tool_start(tool_call_id, tool_name);
                    }
                    AgentEvent::ToolExecutionEnd {
                        tool_call_id,
                        tool_name,
                        result,
                        is_error,
                    } => {
                        let aborted = !publisher.is_current() && *is_error;
                        collector.record_tool_end(
                            tool_call_id,
                            tool_name,
                            &result.details,
                            *is_error,
                            aborted,
                        );
                    }
                    _ => {}
                }
            }
            let trace_end = match &event {
                AgentEvent::ToolExecutionEnd {
                    tool_call_id,
                    tool_name,
                    result,
                    is_error,
                } if trace.is_some() => {
                    let text = result
                        .content
                        .iter()
                        .filter_map(|item| match item {
                            rpi_agent::TextContentOrImage::Text(text) => {
                                Some(text.text.as_str())
                            }
                            rpi_agent::TextContentOrImage::Image(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    Some((
                        tool_call_id.clone(),
                        tool_name.clone(),
                        text,
                        *is_error,
                    ))
                }
                _ => None,
            };
            if let (Some(trace), Some((call_id, name, text, is_error))) =
                (&trace, trace_end)
            {
                let aborted = !publisher.is_current() && is_error;
                trace
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_tool_end(&call_id, &name, &text, is_error, aborted);
            }
            publisher.publish(|| match event {
                AgentEvent::MessageUpdate {
                    assistant_message_event,
                    ..
                } => match *assistant_message_event {
                    AssistantMessageEvent::Start { .. } => {
                        let mut tracker = stream_tracker
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        tracker.last_llm_streamed.clear();
                        tracker.segment_open = true;
                    }
                    AssistantMessageEvent::TextDelta { delta, .. } => {
                        if !delta.is_empty() {
                            let mut tracker = stream_tracker
                                .lock()
                                .unwrap_or_else(
                                    std::sync::PoisonError::into_inner,
                                );
                            if !tracker.segment_open {
                                tracker.last_llm_streamed.clear();
                                tracker.segment_open = true;
                            }
                            tracker.last_llm_streamed.push_str(&delta);
                        }
                        observer.text(&session, &delta);
                    }
                    AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                        observer.reasoning(&session, &delta);
                    }
                    AssistantMessageEvent::Done { .. } => {
                        let mut tracker = stream_tracker
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if !tracker.segment_open {
                            tracker.last_llm_streamed.clear();
                        }
                        tracker.segment_open = false;
                    }
                    AssistantMessageEvent::Error { error, reason, .. } => {
                        let text: String = error
                            .content
                            .iter()
                            .filter_map(|content| match content {
                                rpi_ai::types::Content::Text(text) => {
                                    Some(text.text.as_str())
                                }
                                _ => None,
                            })
                            .collect();
                        tracing::warn!(
                            target: "flowy.prompt",
                            stage = "EngineEmitter",
                            session = %session,
                            ?reason,
                            error = %crate::loop_runner::log_preview(&text, 500),
                            "assistant stream error"
                        );
                    }
                    _ => {}
                },
                AgentEvent::ToolExecutionStart {
                    tool_call_id,
                    tool_name,
                    args,
                } => {
                    if let Some(trace) = &trace {
                        trace
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .record_tool_start(
                                &tool_call_id,
                                &tool_name,
                                &args,
                            );
                    }
                    observer.tool_start(
                        &session,
                        &tool_call_id,
                        &tool_name,
                        &args,
                    );
                }
                AgentEvent::ToolExecutionEnd {
                    tool_call_id,
                    tool_name,
                    result,
                    is_error,
                } => {
                    stream_tracker
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .segment_open = false;
                    let text = result
                        .content
                        .iter()
                        .filter_map(|item| match item {
                            rpi_agent::TextContentOrImage::Text(text) => {
                                Some(text.text.as_str())
                            }
                            rpi_agent::TextContentOrImage::Image(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    observer.tool_end(
                        &session,
                        &tool_call_id,
                        &tool_name,
                        &text,
                        is_error,
                    );
                }
                _ => {}
            });
        })
    }
}
