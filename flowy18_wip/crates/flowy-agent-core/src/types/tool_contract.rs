//! Model-facing tool schemas, execution results, todo sink, and tool runtime context.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

use super::cancel::CancelToken;
use super::message::{ArtifactReceipt, ContentBlock};

/// Model-facing tool schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Parsed arguments for one tool call.
#[derive(Debug, Clone)]
pub struct ToolCallArgs {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

/// The model-facing outcome of one tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ToolExecutionResult {
    Success {
        content: Vec<ContentBlock>,
        value: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        meta: Option<Value>,
        /// Typed host-only result. The registry strips this from tools that
        /// were not explicitly registered as an artifact publisher.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Box<ArtifactReceipt>>,
    },
    Error {
        message: String,
        code: String,
        content: Vec<ContentBlock>,
    },
}

impl ToolExecutionResult {
    pub fn success_text(text: impl Into<String>, value: Value) -> Self {
        Self::Success {
            content: vec![ContentBlock::text(text)],
            value,
            meta: None,
            delivery: None,
        }
    }

    pub fn success_value(value: Value) -> Self {
        let text = serde_json::to_string_pretty(&value)
            .unwrap_or_else(|_| value.to_string());
        Self::success_text(text, value)
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        let message: String = message.into();
        let code: String = code.into();
        Self::Error {
            content: vec![ContentBlock::text(format!("Error: {message}"))],
            message,
            code,
        }
    }

    #[must_use]
    pub const fn is_error(&self) -> bool {
        matches!(self, Self::Error { .. })
    }

    #[must_use]
    pub fn content(&self) -> Vec<ContentBlock> {
        match self {
            Self::Success { content, .. } | Self::Error { content, .. } => {
                content.clone()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

/// Host-owned sink for the `todo_write` tool.
///
/// The core crate never touches a session service or event bus; the embedding
/// host decides where todos live.
pub trait TodoSink: Send + Sync {
    fn replace_todos(&self, agent_id: Option<&str>, todos: Vec<TodoItem>);
}

/// Runtime context handed to a tool body.
#[derive(Clone)]
pub struct ToolRunContext {
    pub signal: CancelToken,
    pub agent_id: Option<String>,
    /// Session that owns the shared work. A worker carries its root session
    /// here; a router carries its own id. Catalog lookups use this instead of
    /// the leaf worker id.
    pub project_session_id: Option<String>,
    pub cwd: Option<String>,
    pub todos: Option<Arc<dyn TodoSink>>,
    /// Stable identifier created and persisted by the host before the turn.
    pub submission_id: Option<String>,
    pub session_origin: crate::session::SessionOrigin,
    /// Dedicated output directory for this submission, if the host assigned
    /// one. It is never inferred from the session's general working directory.
    pub output_root: Option<std::path::PathBuf>,
    /// True only when this engine run has a durable marker committer wired.
    pub artifact_delivery_available: bool,
}

impl std::fmt::Debug for ToolRunContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRunContext")
            .field("cancelled", &self.signal.is_cancelled())
            .field("agent_id", &self.agent_id)
            .field("cwd", &self.cwd)
            .field("has_todo_sink", &self.todos.is_some())
            .field("submission_id", &self.submission_id)
            .field("session_origin", &self.session_origin)
            .field("output_root", &self.output_root)
            .field("project_session_id", &self.project_session_id)
            .field(
                "artifact_delivery_available",
                &self.artifact_delivery_available,
            )
            .finish()
    }
}

impl ToolRunContext {
    /// Catalog identity for this run: the project session when the host set
    /// one, otherwise the leaf session.
    #[must_use]
    pub fn bound_session_id(&self) -> Option<&str> {
        self.project_session_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .or(self.agent_id.as_deref())
    }
}
