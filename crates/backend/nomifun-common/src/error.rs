use std::path::{Component, Path};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};

/// Stable lifecycle reasons returned by `conversation.delete`.
///
/// These are deliberately typed instead of being inferred from the display
/// text of a generic `Conflict` or `Timeout` error. The display text remains
/// user-facing, while the variant owns the HTTP status, machine code, and
/// structured recovery details used by clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConversationDeleteErrorKind {
    #[error("Execution attempt conversations are retained as audit history and cannot be deleted directly")]
    AttemptRetained,

    #[error("Conversation has an unproven running turn from a prior process; deletion requires exact process-empty proof")]
    RunningOrphan,

    #[error("conversation deletion continues in the background; the deleted event is the authoritative success signal")]
    Pending,
}

impl ConversationDeleteErrorKind {
    pub const fn status_code(self) -> StatusCode {
        match self {
            Self::AttemptRetained | Self::RunningOrphan => StatusCode::CONFLICT,
            Self::Pending => StatusCode::BAD_GATEWAY,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::AttemptRetained => "CONVERSATION_ATTEMPT_RETAINED",
            Self::RunningOrphan => "CONVERSATION_RUNNING_ORPHAN",
            Self::Pending => "CONVERSATION_DELETE_PENDING",
        }
    }

    pub fn details(self) -> Value {
        match self {
            Self::AttemptRetained => json!({
                "operation": "conversation.delete",
                "retryable": false,
                "retained_as": "execution_audit",
            }),
            Self::RunningOrphan => json!({
                "operation": "conversation.delete",
                "retryable": false,
                "requires_recovery": true,
            }),
            Self::Pending => json!({
                "operation": "conversation.delete",
                "retryable": true,
                "background": true,
                "authoritative_event": "conversation.listChanged(deleted)",
            }),
        }
    }
}

/// Application-level error with HTTP status code mapping.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Unauthorized: {0}")]
    Unauthorized(String),

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    /// A conflict that carries structured details (by convention a stable
    /// `kind`, plus optional fields) so clients can branch on a machine
    /// reason instead of matching display text.
    ///
    /// Wire-compatible with [`AppError::Conflict`]: same HTTP status (409),
    /// same machine code (`CONFLICT`), and the display string is byte-for-byte
    /// `Conflict: {message}` — the two share one format string on purpose.
    /// Sites that only ask "is this a conflict?" should use
    /// [`AppError::is_conflict`] rather than naming either variant.
    #[error("Conflict: {0}")]
    ConflictWithDetails(String, Value),

    /// A public turn lost the Conversation's durable admission race. The
    /// status/code remain compatible with generic conflicts, while the
    /// structured details let clients reconcile and retry the same operation
    /// without matching display text.
    #[error("Conversation lifecycle rejected durable turn admission")]
    ConversationTurnAdmissionConflict,

    /// A conversation deletion was rejected or moved to background work for
    /// a typed lifecycle reason.
    #[error("{0}")]
    ConversationDelete(ConversationDeleteErrorKind),

    /// A provider cannot be deleted because features still reference it.
    #[error("Provider is in use: {} reference(s)", .0.usages.len())]
    ProviderInUse(crate::provider_usage::ProviderInUseDetails),

    /// No usable (enabled) provider/model is configured to serve a request.
    #[error("No usable model provider is configured: {0}")]
    ProviderUnavailable(String),

    /// The optional managed free-model supply is disabled for this process.
    #[error("Managed free models are disabled: {0}")]
    ManagedFreeModelsDisabled(String),

    #[error("Rate limited")]
    RateLimited,

    /// The email OTP was well-formed but did not match the active session.
    ///
    /// This is intentionally stable so clients can clear the local code and
    /// keep the pending session instead of treating the response as a
    /// transport or server failure.
    #[error("Verification code is invalid")]
    CloudOtpInvalidCode,

    /// The endpoint exists by contract but its backing capability has not
    /// landed yet (placeholder surface). Distinct from `BadRequest`/`NotFound`
    /// so clients can tell "not built yet" from "wrong request".
    #[error("Not implemented: {0}")]
    NotImplemented(String),

    #[error("Internal error: {0}")]
    Internal(String),

    #[error("Bad gateway: {0}")]
    BadGateway(String),

    #[error("Request timeout: {0}")]
    Timeout(String),

    #[error("Unprocessable entity: {0}")]
    UnprocessableEntity(String),

    #[error(
        "Workspace path contains a directory name that begins or ends with whitespace: {0}. Rename the affected directory so its name does not begin or end with whitespace."
    )]
    WorkspacePathEdgeWhitespace(String),

    #[error(
        "Workspace path contains a directory name that begins or ends with whitespace and cannot be used for send or warmup: {0}. Rename the affected directory, then update this conversation or task."
    )]
    WorkspacePathEdgeWhitespaceRuntimeUnsupported(String),
}

/// Internal error response body matching the `ErrorResponse` format from `nomifun-api-types`.
#[derive(Serialize)]
struct ErrorBody {
    success: bool,
    error: String,
    code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
}

impl AppError {
    /// Conversation deletion errors use stable client-facing codes while
    /// retaining the existing HTTP status and lifecycle safeguards.
    pub fn conversation_attempt_retained() -> Self {
        Self::ConversationDelete(ConversationDeleteErrorKind::AttemptRetained)
    }

    pub fn conversation_running_orphan() -> Self {
        Self::ConversationDelete(ConversationDeleteErrorKind::RunningOrphan)
    }

    pub fn conversation_delete_pending() -> Self {
        Self::ConversationDelete(ConversationDeleteErrorKind::Pending)
    }

    /// A [`AppError::Conflict`] that also carries structured `details`.
    pub fn conflict_with_details(message: impl Into<String>, details: Value) -> Self {
        Self::ConflictWithDetails(message.into(), details)
    }

    /// True for the two generic conflict variants — plain [`AppError::Conflict`]
    /// and the detailed [`AppError::ConflictWithDetails`]. The dedicated 409
    /// variants (`ConversationDelete`, `ProviderInUse`,
    /// `ConversationTurnAdmissionConflict`) have their own codes and are not
    /// included, so this is the exact equivalent of matching `Conflict(_)`
    /// before the detailed variant existed.
    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict(_) | Self::ConflictWithDetails(..))
    }

    /// HTTP status code for this error variant.
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::ConflictWithDetails(..) => StatusCode::CONFLICT,
            Self::ConversationTurnAdmissionConflict => StatusCode::CONFLICT,
            Self::ConversationDelete(kind) => kind.status_code(),
            Self::ProviderInUse(_) => StatusCode::CONFLICT,
            Self::ProviderUnavailable(_) => StatusCode::BAD_REQUEST,
            Self::ManagedFreeModelsDisabled(_) => StatusCode::BAD_REQUEST,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::CloudOtpInvalidCode => StatusCode::UNPROCESSABLE_ENTITY,
            Self::NotImplemented(_) => StatusCode::NOT_IMPLEMENTED,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::BadGateway(_) => StatusCode::BAD_GATEWAY,
            Self::Timeout(_) => StatusCode::BAD_GATEWAY,
            Self::UnprocessableEntity(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::WorkspacePathEdgeWhitespace(_) => StatusCode::BAD_REQUEST,
            Self::WorkspacePathEdgeWhitespaceRuntimeUnsupported(_) => StatusCode::BAD_REQUEST,
        }
    }

    /// Machine-readable error code string.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "NOT_FOUND",
            Self::BadRequest(_) => "BAD_REQUEST",
            Self::Unauthorized(_) => "UNAUTHORIZED",
            Self::Forbidden(message) => {
                if message.contains("outside the allowed sandbox") {
                    "PATH_OUTSIDE_SANDBOX"
                } else {
                    "FORBIDDEN"
                }
            }
            Self::Conflict(_) => "CONFLICT",
            Self::ConflictWithDetails(..) => "CONFLICT",
            Self::ConversationTurnAdmissionConflict => "CONFLICT",
            Self::ConversationDelete(kind) => kind.code(),
            Self::ProviderInUse(_) => "PROVIDER_IN_USE",
            Self::ProviderUnavailable(_) => "PROVIDER_UNAVAILABLE",
            Self::ManagedFreeModelsDisabled(_) => "MANAGED_FREE_MODELS_DISABLED",
            Self::RateLimited => "RATE_LIMITED",
            Self::CloudOtpInvalidCode => "CLOUD_OTP_INVALID_CODE",
            Self::NotImplemented(_) => "NOT_IMPLEMENTED",
            Self::Internal(_) => "INTERNAL_ERROR",
            Self::BadGateway(_) => "BAD_GATEWAY",
            Self::Timeout(_) => "TIMEOUT",
            Self::UnprocessableEntity(_) => "UNPROCESSABLE_ENTITY",
            Self::WorkspacePathEdgeWhitespace(_) => "WORKSPACE_PATH_EDGE_WHITESPACE_UNSUPPORTED",
            Self::WorkspacePathEdgeWhitespaceRuntimeUnsupported(_) => {
                "WORKSPACE_PATH_EDGE_WHITESPACE_RUNTIME_UNSUPPORTED"
            }
        }
    }

    /// Structured error metadata for clients that need stable machine-readable
    /// context in addition to the top-level error code.
    pub fn error_details(&self) -> Option<Value> {
        match self {
            Self::WorkspacePathEdgeWhitespace(path) => Some(workspace_path_whitespace_details(path, "create")),
            Self::WorkspacePathEdgeWhitespaceRuntimeUnsupported(path) => {
                Some(workspace_path_whitespace_details(path, "runtime"))
            }
            Self::ProviderInUse(details) => Some(json!({ "usages": details.usages })),
            Self::ConflictWithDetails(_, details) => Some(details.clone()),
            Self::ConversationDelete(kind) => Some(kind.details()),
            Self::ConversationTurnAdmissionConflict => Some(json!({
                "kind": "conversation_turn_admission",
                "retryable": true,
                "reconcile": "conversation.get",
            })),
            _ => None,
        }
    }
}

fn workspace_path_whitespace_details(path: &str, operation: &str) -> Value {
    json!({
        "field": "workspace",
        "workspace_path": path,
        "offending_segments": workspace_path_edge_whitespace_segments(Path::new(path)),
        "operation": operation,
    })
}

/// Return true when any normal directory/file name component in `path` is
/// pathological: it begins or ends with a Unicode whitespace character, or
/// consists entirely of whitespace.
///
/// Interior whitespace ("Application Support", "My Project") is allowed —
/// every process-spawn pipeline in this repo passes the workspace as a
/// discrete argument (`Command::current_dir`, PTY `cwd`, ACP session JSON),
/// which is whitespace-safe, and the per-user data dir on macOS always
/// contains "Application Support". Edge whitespace stays banned: Win32
/// strips trailing spaces on path lookup so such directories break
/// round-tripping, and leading/all-whitespace names are indistinguishable
/// in any UI.
pub fn workspace_path_has_edge_whitespace_segment(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(segment) => segment_has_edge_whitespace(&segment.to_string_lossy()),
        _ => false,
    })
}

fn segment_has_edge_whitespace(segment: &str) -> bool {
    let trimmed = segment.trim();
    trimmed.len() != segment.len() || trimmed.is_empty()
}

fn workspace_path_edge_whitespace_segments(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(segment) => {
                let value = segment.to_string_lossy().to_string();
                if segment_has_edge_whitespace(&value) { Some(value) } else { None }
            }
            _ => None,
        })
        .collect()
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        // Observability: the HTTP access log (router trace layer) records only
        // status + latency, so a storm of `Internal` errors on one endpoint is
        // indistinguishable from any other 500. Emit the machine code + message
        // for 5xx here — this is the one place that still holds the typed error
        // before it collapses into an opaque HTTP body — so incidents are
        // diagnosable (e.g. a workspace 500 vs a DB 500). 4xx are left to the
        // access log to avoid doubling routine client-error noise.
        if status.is_server_error() {
            tracing::error!(
                code = self.error_code(),
                status = status.as_u16(),
                error = %self,
                "request failed with server error"
            );
        }
        let body = ErrorBody {
            success: false,
            error: self.to_string(),
            code: self.error_code().to_owned(),
            details: self.error_details(),
        };
        (status, axum::Json(body)).into_response()
    }
}

/// Wrap an error to display its full `source()` chain as "outer: inner1: inner2" in a single log line.
pub struct ErrorChain<'a>(pub &'a (dyn std::error::Error + 'static));

impl std::fmt::Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)?;
        let mut src = self.0.source();
        while let Some(inner) = src {
            write!(f, ": {inner}")?;
            src = inner.source();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[test]
    fn test_status_codes() {
        assert_eq!(AppError::NotFound("x".into()).status_code(), StatusCode::NOT_FOUND);
        assert_eq!(AppError::BadRequest("x".into()).status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(
            AppError::Unauthorized("x".into()).status_code(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(AppError::Forbidden("x".into()).status_code(), StatusCode::FORBIDDEN);
        assert_eq!(AppError::Conflict("x".into()).status_code(), StatusCode::CONFLICT);
        assert_eq!(
            AppError::ConversationTurnAdmissionConflict.status_code(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            AppError::conversation_attempt_retained().status_code(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            AppError::conversation_running_orphan().status_code(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            AppError::conversation_delete_pending().status_code(),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(AppError::RateLimited.status_code(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(AppError::CloudOtpInvalidCode.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            AppError::Internal("x".into()).status_code(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(AppError::BadGateway("x".into()).status_code(), StatusCode::BAD_GATEWAY);
        assert_eq!(AppError::Timeout("x".into()).status_code(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            AppError::UnprocessableEntity("x".into()).status_code(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            AppError::WorkspacePathEdgeWhitespace("x".into()).status_code(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            AppError::WorkspacePathEdgeWhitespaceRuntimeUnsupported("x".into()).status_code(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn test_error_codes() {
        assert_eq!(AppError::NotFound("x".into()).error_code(), "NOT_FOUND");
        assert_eq!(AppError::BadRequest("x".into()).error_code(), "BAD_REQUEST");
        assert_eq!(AppError::Unauthorized("x".into()).error_code(), "UNAUTHORIZED");
        assert_eq!(AppError::Forbidden("x".into()).error_code(), "FORBIDDEN");
        assert_eq!(
            AppError::Forbidden("path '/tmp/x' is outside the allowed sandbox".into()).error_code(),
            "PATH_OUTSIDE_SANDBOX"
        );
        assert_eq!(AppError::Conflict("x".into()).error_code(), "CONFLICT");
        assert_eq!(AppError::ConversationTurnAdmissionConflict.error_code(), "CONFLICT");
        assert_eq!(
            AppError::conversation_attempt_retained().error_code(),
            "CONVERSATION_ATTEMPT_RETAINED"
        );
        assert_eq!(
            AppError::conversation_running_orphan().error_code(),
            "CONVERSATION_RUNNING_ORPHAN"
        );
        assert_eq!(
            AppError::conversation_delete_pending().error_code(),
            "CONVERSATION_DELETE_PENDING"
        );
        assert_eq!(
            AppError::ManagedFreeModelsDisabled("disabled".into()).error_code(),
            "MANAGED_FREE_MODELS_DISABLED"
        );
        assert_eq!(AppError::RateLimited.error_code(), "RATE_LIMITED");
        assert_eq!(AppError::CloudOtpInvalidCode.error_code(), "CLOUD_OTP_INVALID_CODE");
        assert_eq!(AppError::Internal("x".into()).error_code(), "INTERNAL_ERROR");
        assert_eq!(AppError::BadGateway("x".into()).error_code(), "BAD_GATEWAY");
        assert_eq!(AppError::Timeout("x".into()).error_code(), "TIMEOUT");
        assert_eq!(
            AppError::UnprocessableEntity("x".into()).error_code(),
            "UNPROCESSABLE_ENTITY"
        );
        assert_eq!(
            AppError::WorkspacePathEdgeWhitespace("x".into()).error_code(),
            "WORKSPACE_PATH_EDGE_WHITESPACE_UNSUPPORTED"
        );
        assert_eq!(
            AppError::WorkspacePathEdgeWhitespaceRuntimeUnsupported("x".into()).error_code(),
            "WORKSPACE_PATH_EDGE_WHITESPACE_RUNTIME_UNSUPPORTED"
        );
    }

    #[test]
    fn conversation_delete_errors_expose_structured_details() {
        assert_eq!(
            AppError::conversation_attempt_retained().error_details(),
            Some(json!({
                "operation": "conversation.delete",
                "retryable": false,
                "retained_as": "execution_audit",
            }))
        );
        assert_eq!(
            AppError::conversation_running_orphan().error_details(),
            Some(json!({
                "operation": "conversation.delete",
                "retryable": false,
                "requires_recovery": true,
            }))
        );
        assert_eq!(
            AppError::conversation_delete_pending().error_details(),
            Some(json!({
                "operation": "conversation.delete",
                "retryable": true,
                "background": true,
                "authoritative_event": "conversation.listChanged(deleted)",
            }))
        );
    }

    #[test]
    fn conversation_turn_admission_conflict_exposes_structured_details() {
        assert_eq!(
            AppError::ConversationTurnAdmissionConflict.error_details(),
            Some(json!({
                "kind": "conversation_turn_admission",
                "retryable": true,
                "reconcile": "conversation.get",
            }))
        );
    }

    #[tokio::test]
    async fn conversation_turn_admission_conflict_response_keeps_conflict_compatibility() {
        let response = AppError::ConversationTurnAdmissionConflict.into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["success"], false);
        assert_eq!(body["code"], "CONFLICT");
        assert_eq!(
            body["details"],
            json!({
                "kind": "conversation_turn_admission",
                "retryable": true,
                "reconcile": "conversation.get",
            })
        );
    }

    /// sf5：带原因码的冲突与等价裸 `Conflict` 在线缆面逐项相同（HTTP 状态 /
    /// 机器码 / Display 逐字），只多一个 `details`——按报文判定冲突的落点
    /// （日志、`skipped_busy`、取消识别）因此不漂移。
    #[test]
    fn conflict_with_details_matches_plain_conflict_on_the_wire() {
        let detailed = AppError::conflict_with_details(
            "课程已归档",
            json!({ "kind": "course.archived" }),
        );
        let plain = AppError::Conflict("课程已归档".into());
        assert_eq!(detailed.status_code(), StatusCode::CONFLICT);
        assert_eq!(detailed.status_code(), plain.status_code());
        assert_eq!(detailed.error_code(), "CONFLICT");
        assert_eq!(detailed.error_code(), plain.error_code());
        assert_eq!(detailed.to_string(), "Conflict: 课程已归档");
        assert_eq!(detailed.to_string(), plain.to_string());
    }

    /// sf5：原因码经 `details` 通道出体；裸 `Conflict` 的 `details` 仍恒
    /// `None`（既有语义不动）。
    #[test]
    fn conflict_with_details_exposes_details_and_plain_conflict_stays_bare() {
        assert_eq!(
            AppError::conflict_with_details(
                "quiz not due: 2/6",
                json!({ "kind": "quiz.not_due", "settled": 2, "trigger": 6 })
            )
            .error_details(),
            Some(json!({ "kind": "quiz.not_due", "settled": 2, "trigger": 6 }))
        );
        assert_eq!(AppError::Conflict("x".into()).error_details(), None);
    }

    /// sf5：HTTP 体 = 裸 Conflict 的体 + `details`（status 409、code CONFLICT、
    /// error 文本逐字相同）。
    #[tokio::test]
    async fn conflict_with_details_response_body_keeps_conflict_envelope() {
        let response = AppError::conflict_with_details(
            "课程已归档",
            json!({ "kind": "course.archived" }),
        )
        .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let detailed: Value = serde_json::from_slice(&body).unwrap();

        let response = AppError::Conflict("课程已归档".into()).into_response();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let plain: Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(detailed["success"], false);
        assert_eq!(detailed["error"], plain["error"]);
        assert_eq!(detailed["code"], plain["code"]);
        assert_eq!(detailed["code"], "CONFLICT");
        assert_eq!(detailed["details"], json!({ "kind": "course.archived" }));
        assert!(plain.get("details").is_none());
    }

    /// sf5：只按「是不是冲突」分流的落点用 `is_conflict`，两种冲突变体同答；
    /// 其它同为 409 的专用变体不计入（既有 `Conflict(_)` 匹配面的逐字等价）。
    #[test]
    fn is_conflict_answers_for_both_generic_conflict_variants_only() {
        assert!(AppError::Conflict("x".into()).is_conflict());
        assert!(AppError::conflict_with_details("x", json!({ "kind": "k" })).is_conflict());
        assert!(!AppError::NotFound("x".into()).is_conflict());
        assert!(!AppError::BadRequest("x".into()).is_conflict());
        assert!(!AppError::ConversationTurnAdmissionConflict.is_conflict());
        assert!(!AppError::ProviderUnavailable("x".into()).is_conflict());
    }

    #[tokio::test]
    async fn conversation_delete_response_body_exposes_stable_contract() {
        let cases = [
            (
                AppError::conversation_attempt_retained(),
                StatusCode::CONFLICT,
                "CONVERSATION_ATTEMPT_RETAINED",
                json!({
                    "operation": "conversation.delete",
                    "retryable": false,
                    "retained_as": "execution_audit",
                }),
            ),
            (
                AppError::conversation_running_orphan(),
                StatusCode::CONFLICT,
                "CONVERSATION_RUNNING_ORPHAN",
                json!({
                    "operation": "conversation.delete",
                    "retryable": false,
                    "requires_recovery": true,
                }),
            ),
            (
                AppError::conversation_delete_pending(),
                StatusCode::BAD_GATEWAY,
                "CONVERSATION_DELETE_PENDING",
                json!({
                    "operation": "conversation.delete",
                    "retryable": true,
                    "background": true,
                    "authoritative_event": "conversation.listChanged(deleted)",
                }),
            ),
        ];

        for (error, status, code, details) in cases {
            let response = error.into_response();
            assert_eq!(response.status(), status);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["success"], false);
            assert_eq!(body["code"], code);
            assert_eq!(body["details"], details);
        }
    }

    #[test]
    fn test_error_display() {
        assert_eq!(AppError::NotFound("user 123".into()).to_string(), "Not found: user 123");
        assert_eq!(AppError::RateLimited.to_string(), "Rate limited");
        assert_eq!(AppError::CloudOtpInvalidCode.to_string(), "Verification code is invalid");
    }

    #[test]
    fn test_into_response_status() {
        let resp = AppError::NotFound("test".into()).into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_into_response_body_format() {
        let resp = AppError::NotFound("user 42".into()).into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(json["success"], false);
        assert_eq!(json["error"], "Not found: user 42");
        assert_eq!(json["code"], "NOT_FOUND");
    }

    #[tokio::test]
    async fn test_rate_limited_response_body() {
        let resp = AppError::RateLimited.into_response();
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);

        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(json["success"], false);
        assert_eq!(json["error"], "Rate limited");
        assert_eq!(json["code"], "RATE_LIMITED");
        assert!(json.get("details").is_none());
    }

    #[tokio::test]
    async fn test_invalid_cloud_otp_response_body_is_stable() {
        let resp = AppError::CloudOtpInvalidCode.into_response();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(json["success"], false);
        assert_eq!(json["code"], "CLOUD_OTP_INVALID_CODE");
        assert_eq!(json["error"], "Verification code is invalid");
    }

    #[tokio::test]
    async fn test_workspace_whitespace_response_contains_details() {
        let resp = AppError::WorkspacePathEdgeWhitespace("/tmp/Archive ".into()).into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(json["code"], "WORKSPACE_PATH_EDGE_WHITESPACE_UNSUPPORTED");
        assert_eq!(json["details"]["field"], "workspace");
        assert_eq!(json["details"]["workspace_path"], "/tmp/Archive ");
        assert_eq!(json["details"]["offending_segments"], serde_json::json!(["Archive "]));
        assert_eq!(json["details"]["operation"], "create");
    }

    #[tokio::test]
    async fn test_workspace_runtime_whitespace_response_contains_details() {
        let resp = AppError::WorkspacePathEdgeWhitespaceRuntimeUnsupported("/tmp/Archive ".into()).into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(json["code"], "WORKSPACE_PATH_EDGE_WHITESPACE_RUNTIME_UNSUPPORTED");
        assert_eq!(json["details"]["field"], "workspace");
        assert_eq!(json["details"]["workspace_path"], "/tmp/Archive ");
        assert_eq!(json["details"]["offending_segments"], serde_json::json!(["Archive "]));
        assert_eq!(json["details"]["operation"], "runtime");
    }

    #[test]
    fn test_workspace_path_has_edge_whitespace_segment() {
        // Interior whitespace is allowed — the macOS per-user data dir
        // ("Application Support") and ordinary project names depend on it.
        assert!(!workspace_path_has_edge_whitespace_segment(Path::new(
            "/Users/u/Library/Application Support/Flowy/Nomi/conversations/nomi-temp-1"
        )));
        assert!(!workspace_path_has_edge_whitespace_segment(Path::new("/tmp/my project")));
        assert!(!workspace_path_has_edge_whitespace_segment(Path::new("/tmp/my-project")));
        // Edge whitespace stays rejected: trailing, leading, all-whitespace.
        assert!(workspace_path_has_edge_whitespace_segment(Path::new("/tmp/project ")));
        assert!(workspace_path_has_edge_whitespace_segment(Path::new("/tmp/ project")));
        assert!(workspace_path_has_edge_whitespace_segment(Path::new("/tmp/\u{3000}/x")));
        assert!(workspace_path_has_edge_whitespace_segment(Path::new("/tmp/tab\t")));
    }

    #[test]
    fn test_workspace_path_edge_whitespace_segments() {
        assert_eq!(
            workspace_path_edge_whitespace_segments(Path::new("/tmp/my project/ leading/Archive ")),
            vec![" leading".to_owned(), "Archive ".to_owned()]
        );
    }

    #[derive(Debug, thiserror::Error)]
    #[error("inner cause")]
    struct Inner;

    #[derive(Debug, thiserror::Error)]
    #[error("outer: {message}")]
    struct Outer {
        message: String,
        #[source]
        source: Inner,
    }

    #[test]
    fn test_error_chain_single_error() {
        let err = AppError::NotFound("x".into());
        assert_eq!(format!("{}", ErrorChain(&err)), err.to_string());
    }

    #[test]
    fn test_error_chain_nested() {
        let err = Outer {
            message: "boom".into(),
            source: Inner,
        };
        assert_eq!(format!("{}", ErrorChain(&err)), "outer: boom: inner cause");
    }

    #[tokio::test]
    async fn provider_in_use_response_shape() {
        use crate::provider_usage::{ProviderInUseDetails, ProviderUsage, ProviderUsageFeature};
        let err = AppError::ProviderInUse(ProviderInUseDetails {
            usages: vec![ProviderUsage {
                feature: ProviderUsageFeature::DesktopCompanion,
                label: "大聪明".into(),
                target_id: Some("cmp_1".into()),
            }],
        });
        assert_eq!(err.status_code(), StatusCode::CONFLICT);
        assert_eq!(err.error_code(), "PROVIDER_IN_USE");
        let resp = err.into_response();
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "PROVIDER_IN_USE");
        assert_eq!(json["details"]["usages"][0]["feature"], "desktopCompanion");
        assert_eq!(json["details"]["usages"][0]["label"], "大聪明");
        assert_eq!(json["details"]["usages"][0]["targetId"], "cmp_1");
    }

    #[test]
    fn provider_unavailable_code_and_status() {
        let err = AppError::ProviderUnavailable("no enabled provider".into());
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(err.error_code(), "PROVIDER_UNAVAILABLE");
    }
}
