//! 副作用重试红线与纯只读 AIMD 退避控制器。
//!
//! 命中以下四项之一时立刻停机并转 `needs_verification`（0 自动重试）：
//! 1. 工具声明为 `Write`（非只读）；
//! 2. WAL `intent` 已落盘；
//! 3. 不可撤销外部动作；
//! 4. 发生 `Timeout`（结果不确定）。
//!
//! 仅纯只读请求在遇到 `RateLimited` / `TransientUpstream` 时进入 AIMD 退避；
//! 若服务端返回 `Retry-After > 10s`，立刻停机交回用户而非静默长等。
//! 全部退避计时均锚定在 [`MonotonicClock`] 上。

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use flowy_core::monotonic_clock::{
    MonotonicClock, MonotonicDeadline, SystemMonotonicClock,
};

use crate::provider_contract::ProviderError;
use crate::retry_policy::{
    contains_status_code, has_transient_http_status_lower,
};
use crate::transport::parse_retry_after_ms;

/// Hard ceiling on server-requested `Retry-After`: values strictly greater
/// than 10s stop immediately and hand control back to the user.
pub const MAX_AUTO_RETRY_AFTER: Duration = Duration::from_secs(10);

/// Default maximum automatic retries for pure read-only transient errors.
pub const DEFAULT_READONLY_MAX_RETRIES: u32 = 3;

/// Default base AIMD backoff duration for pure read-only transient errors.
pub const DEFAULT_BASE_BACKOFF: Duration = Duration::from_millis(250);

/// Declared side-effect capability of an operation or tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolEffectClass {
    ReadOnly,
    Write,
}

/// Execution context evaluated against the side-effect retry red line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryBoundaryContext {
    pub effect_class: ToolEffectClass,
    pub wal_intent_recorded: bool,
    pub irreversible_external_action: bool,
}

impl RetryBoundaryContext {
    #[must_use]
    pub const fn read_only() -> Self {
        Self {
            effect_class: ToolEffectClass::ReadOnly,
            wal_intent_recorded: false,
            irreversible_external_action: false,
        }
    }

    #[must_use]
    pub const fn write_tool() -> Self {
        Self {
            effect_class: ToolEffectClass::Write,
            wal_intent_recorded: false,
            irreversible_external_action: false,
        }
    }
}

/// Structured failure class evaluated by [`RetryBoundaryController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetryErrorKind {
    RateLimited {
        retry_after: Option<Duration>,
        message: String,
    },
    TransientUpstream {
        status_code: Option<u16>,
        message: String,
    },
    Timeout {
        message: String,
    },
    NonRetryable {
        message: String,
    },
}

impl RetryErrorKind {
    /// Converts a structured [`ProviderError`] into a [`RetryErrorKind`].
    #[must_use]
    pub fn from_provider_error(err: &ProviderError) -> Self {
        match err {
            ProviderError::RateLimited {
                retry_after_ms,
                message,
            }
            | ProviderError::EndpointBusy {
                retry_after_ms,
                message,
            } => Self::RateLimited {
                retry_after: retry_after_ms.map(Duration::from_millis),
                message: message.clone(),
            },
            ProviderError::TransientUpstream {
                status_code,
                message,
            } => {
                let lower = message.to_ascii_lowercase();
                if is_timeout_message(message)
                    || matches!(*status_code, Some(408 | 504))
                    || contains_status_code(&lower, "504")
                {
                    Self::Timeout {
                        message: message.clone(),
                    }
                } else {
                    Self::TransientUpstream {
                        status_code: *status_code,
                        message: message.clone(),
                    }
                }
            }
            ProviderError::AuthFailed { message }
            | ProviderError::ContextLimitExceeded { message, .. }
            | ProviderError::EndpointOffline { message }
            | ProviderError::InvalidRequest { message } => Self::NonRetryable {
                message: message.clone(),
            },
            ProviderError::Cancelled => Self::NonRetryable {
                message: "cancelled".to_owned(),
            },
        }
    }

    /// Classifies an HTTP status code and error text into a [`RetryErrorKind`].
    #[must_use]
    pub fn from_http_error(
        status_code: Option<u16>,
        retry_after: Option<Duration>,
        message: impl Into<String>,
    ) -> Self {
        let message = message.into();
        let lower = message.to_ascii_lowercase();
        if matches!(status_code, Some(408 | 504))
            || contains_status_code(&lower, "504")
            || is_timeout_message(&message)
        {
            return Self::Timeout { message };
        }
        if status_code == Some(429)
            || contains_status_code(&lower, "429")
            || lower.contains("rate limit")
        {
            let resolved_retry_after = retry_after.or_else(|| {
                parse_retry_after_ms(&lower).map(Duration::from_millis)
            });
            return Self::RateLimited {
                retry_after: resolved_retry_after,
                message,
            };
        }
        if matches!(status_code, Some(500 | 502 | 503))
            || has_transient_http_status_lower(&lower)
        {
            return Self::TransientUpstream {
                status_code,
                message,
            };
        }
        Self::NonRetryable { message }
    }

    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::RateLimited { message, .. }
            | Self::TransientUpstream { message, .. }
            | Self::Timeout { message }
            | Self::NonRetryable { message } => message,
        }
    }
}

fn is_timeout_message(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("deadline elapsed")
}

/// Which exact red line blocked automatic retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryRedLine {
    WriteTool,
    WalIntentRecorded,
    IrreversibleExternalAction,
    Timeout,
}

/// Action returned by [`RetryBoundaryController::evaluate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetryDecision {
    /// Safe pure-read retry scheduled via AIMD backoff anchored to [`MonotonicClock`].
    RetryAfter {
        attempt: u32,
        delay: Duration,
        deadline: MonotonicDeadline,
        concurrency_window: u32,
    },
    /// Hit one of the four side-effect red lines: 0 auto-retries, transition
    /// immediately to `needs_verification`.
    NeedsVerification {
        red_line: RetryRedLine,
        reason: String,
    },
    /// Server requested `Retry-After > 10s`: stop immediately and hand back to user.
    StopForUser {
        retry_after: Duration,
        reason: String,
    },
    /// Retry budget exhausted or failure is deterministic / non-retryable.
    StopNoRetry { attempts: u32, reason: String },
}

/// AIMD congestion/backoff controller with hard side-effect red lines anchored
/// to a [`MonotonicClock`].
#[derive(Clone, Debug)]
pub struct RetryBoundaryController {
    clock: Arc<dyn MonotonicClock>,
    max_retries: u32,
    base_delay: Duration,
    max_delay: Duration,
    current_delay: Duration,
    concurrency_window: u32,
    max_concurrency_window: u32,
}

impl Default for RetryBoundaryController {
    fn default() -> Self {
        Self::new(Arc::new(SystemMonotonicClock::new()))
    }
}

impl RetryBoundaryController {
    /// Creates a controller anchored to `clock` with default AIMD parameters.
    #[must_use]
    pub fn new(clock: Arc<dyn MonotonicClock>) -> Self {
        Self {
            clock,
            max_retries: DEFAULT_READONLY_MAX_RETRIES,
            base_delay: DEFAULT_BASE_BACKOFF,
            max_delay: MAX_AUTO_RETRY_AFTER,
            current_delay: DEFAULT_BASE_BACKOFF,
            concurrency_window: 4,
            max_concurrency_window: 8,
        }
    }

    /// Creates a 0-inner-retry boundary controller that enforces side-effect and
    /// timeout red lines (`NeedsVerification`) while deferring transient retry
    /// scheduling to an outer durable retry queue (e.g. `AcceptanceQueue`).
    #[must_use]
    pub fn zero_auto_retry() -> Self {
        Self::default().with_max_retries(0)
    }

    #[must_use]
    pub const fn max_retries(&self) -> u32 {
        self.max_retries
    }

    #[must_use]
    pub const fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    #[must_use]
    pub fn with_base_delay(mut self, base_delay: Duration) -> Self {
        let clamped = base_delay.min(self.max_delay);
        self.base_delay = clamped;
        self.current_delay = clamped;
        self
    }

    #[must_use]
    pub const fn concurrency_window(&self) -> u32 {
        self.concurrency_window
    }

    /// AIMD additive increase after a clean read-only success.
    pub fn record_success(&mut self) {
        self.concurrency_window = self
            .concurrency_window
            .saturating_add(1)
            .min(self.max_concurrency_window);
        self.current_delay = self.base_delay;
    }

    /// Evaluates whether a failed attempt may auto-retry under the red line.
    ///
    /// `prior_retries` is the count of automatic retries already performed
    /// (`0` on the initial failure).
    pub fn evaluate(
        &mut self,
        ctx: &RetryBoundaryContext,
        error: &RetryErrorKind,
        prior_retries: u32,
    ) -> RetryDecision {
        // 1. Hard side-effect red line (0 auto-retries -> immediate `needs_verification`).
        if ctx.effect_class == ToolEffectClass::Write {
            return RetryDecision::NeedsVerification {
                red_line: RetryRedLine::WriteTool,
                reason: format!(
                    "needs_verification: write tool hit failure ({}); 0 auto-retries permitted",
                    error.message()
                ),
            };
        }
        if ctx.wal_intent_recorded {
            return RetryDecision::NeedsVerification {
                red_line: RetryRedLine::WalIntentRecorded,
                reason: format!(
                    "needs_verification: WAL intent already recorded before failure ({}); 0 auto-retries permitted",
                    error.message()
                ),
            };
        }
        if ctx.irreversible_external_action {
            return RetryDecision::NeedsVerification {
                red_line: RetryRedLine::IrreversibleExternalAction,
                reason: format!(
                    "needs_verification: irreversible external action failed ({}); 0 auto-retries permitted",
                    error.message()
                ),
            };
        }
        if let RetryErrorKind::Timeout { message } = error {
            return RetryDecision::NeedsVerification {
                red_line: RetryRedLine::Timeout,
                reason: format!(
                    "needs_verification: operation timed out ({message}); 0 auto-retries permitted"
                ),
            };
        }

        // 2. Pure read-only rate-limit & transient upstream AIMD handling.
        let server_retry_after = match error {
            RetryErrorKind::RateLimited { retry_after, .. } => *retry_after,
            RetryErrorKind::TransientUpstream { .. } => None,
            RetryErrorKind::NonRetryable { message } => {
                return RetryDecision::StopNoRetry {
                    attempts: prior_retries.saturating_add(1),
                    reason: message.clone(),
                };
            }
            RetryErrorKind::Timeout { .. } => unreachable!("handled above"),
        };

        if let Some(ra) = server_retry_after
            && ra > MAX_AUTO_RETRY_AFTER
        {
            return RetryDecision::StopForUser {
                retry_after: ra,
                reason: format!(
                    "rate limited with Retry-After={}s (> {}s ceiling); handing back to user",
                    ra.as_secs(),
                    MAX_AUTO_RETRY_AFTER.as_secs()
                ),
            };
        }

        if prior_retries >= self.max_retries {
            return RetryDecision::StopNoRetry {
                attempts: prior_retries.saturating_add(1),
                reason: format!(
                    "read-only retry budget exhausted after {} retries: {}",
                    self.max_retries,
                    error.message()
                ),
            };
        }

        // AIMD multiplicative decrease on congestion / upstream 5xx.
        self.concurrency_window = (self.concurrency_window / 2).max(1);
        let computed = self.current_delay.min(self.max_delay);
        self.current_delay =
            self.current_delay.saturating_mul(2).min(self.max_delay);
        let delay = server_retry_after
            .map_or(computed, |ra| ra.max(computed))
            .min(self.max_delay);
        let deadline = MonotonicDeadline::after(self.clock.now(), delay);

        RetryDecision::RetryAfter {
            attempt: prior_retries.saturating_add(1),
            delay,
            deadline,
            concurrency_window: self.concurrency_window,
        }
    }

    /// Executes an async operation guarded by this retry boundary, delegating
    /// backoff waits to `wait_until` (allowing deterministic `FakeMonotonicClock`
    /// execution without wall-clock sleeps in tests).
    pub async fn execute_with_waiter<T, Op, Fut, Wait, WaitFut>(
        &mut self,
        ctx: &RetryBoundaryContext,
        mut op: Op,
        mut wait_until: Wait,
    ) -> Result<T, RetryDecision>
    where
        Op: FnMut(u32) -> Fut,
        Fut: Future<Output = Result<T, RetryErrorKind>>,
        Wait: FnMut(MonotonicDeadline, Duration) -> WaitFut,
        WaitFut: Future<Output = ()>,
    {
        let mut prior_retries = 0_u32;
        loop {
            match op(prior_retries).await {
                Ok(value) => {
                    self.record_success();
                    return Ok(value);
                }
                Err(error) => {
                    let decision = self.evaluate(ctx, &error, prior_retries);
                    match decision {
                        RetryDecision::RetryAfter {
                            attempt,
                            delay,
                            deadline,
                            ..
                        } => {
                            wait_until(deadline, delay).await;
                            prior_retries = attempt;
                        }
                        terminal => return Err(terminal),
                    }
                }
            }
        }
    }
}
