//! Live provider stream wrapper enforcing [`RetryBoundaryController`] with
//! [`CancelToken`]-aware AIMD waits and [`IncompleteStopReason::NeedsVerification`]
//! escalation on red-line hits.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rpi_agent::StreamFn;
use rpi_ai::types::{
    AssistantMessage, AssistantMessageEvent, ErrorReason, StopReason,
};

use super::IncompleteStopReason;
use super::retry_boundary::{
    RetryBoundaryContext, RetryBoundaryController, RetryDecision,
    RetryErrorKind,
};
use crate::transport::map_assistant_error_to_provider_error;
use crate::types::CancelToken;

fn aborted_event(model: &rpi_ai::Model) -> AssistantMessageEvent {
    let mut msg = AssistantMessage::empty(
        model.api.clone(),
        model.provider.clone(),
        model.id.clone(),
        0,
    );
    msg.stop_reason = StopReason::Aborted;
    AssistantMessageEvent::Error {
        reason: ErrorReason::Aborted,
        error: msg,
    }
}

/// Wraps a provider [`StreamFn`] with live [`RetryBoundaryController`] enforcement
/// honoring [`CancelToken`] during backoff waits and surfacing red-line hits as
/// [`IncompleteStopReason::NeedsVerification`].
pub(super) fn wrap_stream_with_retry_boundary(
    inner: StreamFn,
    controller: RetryBoundaryController,
    cancel: CancelToken,
    needs_verification_slot: Arc<Mutex<Option<IncompleteStopReason>>>,
) -> StreamFn {
    let shared_ctrl = Arc::new(Mutex::new(controller));
    rpi_agent::stream_fn(move |requested, context, options| {
        let requested = requested.clone();
        let context = context.clone();
        let options = options.clone();
        let inner = Arc::clone(&inner);
        let shared_ctrl = Arc::clone(&shared_ctrl);
        let cancel = cancel.clone();
        let nv_slot = Arc::clone(&needs_verification_slot);
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let stream_cancel = producer.cancellation_token();
        tokio::spawn(async move {
            let mut prior_retries = 0_u32;
            'attempts: loop {
                if cancel.is_cancelled() {
                    let _ = producer.push(aborted_event(&requested)).await;
                    break 'attempts;
                }
                let mut attempt_stream = inner(&requested, &context, &options);
                let mut pending_start: Option<AssistantMessageEvent> = None;
                let mut emitted_output = false;
                let retry_delay: Duration = loop {
                    let maybe_event = tokio::select! {
                        biased;
                        () = stream_cancel.cancelled() => break 'attempts,
                        () = cancel.cancelled() => {
                            let _ = producer.push(aborted_event(&requested)).await;
                            break 'attempts;
                        }
                        ev = attempt_stream.next() => ev,
                    };
                    let Some(event) = maybe_event else {
                        break 'attempts;
                    };
                    match event {
                        ev @ AssistantMessageEvent::Start { .. } => {
                            pending_start = Some(ev);
                        }
                        AssistantMessageEvent::Error { reason, mut error } => {
                            if cancel.is_cancelled()
                                || reason == ErrorReason::Aborted
                                || error.stop_reason == StopReason::Aborted
                            {
                                if let Some(s) = pending_start.take() {
                                    let _ = producer.push(s).await;
                                }
                                let _ = producer
                                    .push(AssistantMessageEvent::Error {
                                        reason,
                                        error,
                                    })
                                    .await;
                                break 'attempts;
                            }
                            let p_err = map_assistant_error_to_provider_error(
                                &error, reason, false,
                            );
                            let kind =
                                RetryErrorKind::from_provider_error(&p_err);
                            let (decision, ctrl_max_retries) = {
                                let mut guard =
                                    shared_ctrl.lock().unwrap_or_else(
                                        std::sync::PoisonError::into_inner,
                                    );
                                let decision = guard.evaluate(
                                    &RetryBoundaryContext::read_only(),
                                    &kind,
                                    prior_retries,
                                );
                                (decision, guard.max_retries())
                            };
                            match decision {
                                RetryDecision::RetryAfter {
                                    attempt,
                                    delay,
                                    ..
                                } if !emitted_output => {
                                    prior_retries = attempt;
                                    break delay;
                                }
                                RetryDecision::NeedsVerification {
                                    reason: nv_reason,
                                    ..
                                } => {
                                    *nv_slot.lock().unwrap_or_else(
                                        std::sync::PoisonError::into_inner,
                                    ) = Some(
                                        IncompleteStopReason::NeedsVerification {
                                            reason: nv_reason.clone(),
                                        },
                                    );
                                    error.stop_reason = StopReason::Error;
                                    error.error_message = Some(nv_reason);
                                    if let Some(s) = pending_start.take() {
                                        let _ = producer.push(s).await;
                                    }
                                    let _ = producer
                                        .push(AssistantMessageEvent::Error {
                                            reason: ErrorReason::Error,
                                            error,
                                        })
                                        .await;
                                    break 'attempts;
                                }
                                RetryDecision::StopForUser {
                                    reason: stop_reason,
                                    ..
                                } => {
                                    error.stop_reason = StopReason::Error;
                                    if ctrl_max_retries > 0
                                        || error
                                            .error_message
                                            .as_deref()
                                            .is_none_or(|m| m.trim().is_empty())
                                    {
                                        error.error_message = Some(stop_reason);
                                    }
                                    if let Some(s) = pending_start.take() {
                                        let _ = producer.push(s).await;
                                    }
                                    let _ = producer
                                        .push(AssistantMessageEvent::Error {
                                            reason: ErrorReason::Error,
                                            error,
                                        })
                                        .await;
                                    break 'attempts;
                                }
                                RetryDecision::RetryAfter { .. }
                                | RetryDecision::StopNoRetry { .. } => {
                                    if let Some(s) = pending_start.take() {
                                        let _ = producer.push(s).await;
                                    }
                                    let _ = producer
                                        .push(AssistantMessageEvent::Error {
                                            reason,
                                            error,
                                        })
                                        .await;
                                    break 'attempts;
                                }
                            }
                        }
                        AssistantMessageEvent::Done { reason, message } => {
                            if message.stop_reason != StopReason::Error {
                                shared_ctrl
                                    .lock()
                                    .unwrap_or_else(
                                        std::sync::PoisonError::into_inner,
                                    )
                                    .record_success();
                            }
                            if let Some(s) = pending_start.take() {
                                let _ = producer.push(s).await;
                            }
                            let _ = producer
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message,
                                })
                                .await;
                            break 'attempts;
                        }
                        other => {
                            emitted_output = true;
                            if let Some(s) = pending_start.take()
                                && !producer.push(s).await
                            {
                                break 'attempts;
                            }
                            if !producer.push(other).await {
                                break 'attempts;
                            }
                        }
                    }
                };
                drop(attempt_stream);
                tokio::select! {
                    biased;
                    () = stream_cancel.cancelled() => break 'attempts,
                    () = cancel.cancelled() => {
                        let _ = producer.push(aborted_event(&requested)).await;
                        break 'attempts;
                    }
                    () = tokio::time::sleep(retry_delay) => {}
                }
            }
            drop(producer);
        });
        consumer
    })
}
