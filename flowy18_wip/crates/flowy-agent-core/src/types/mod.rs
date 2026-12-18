//! Message and tool vocabulary owned by the client, not by a kernel crate.
//!
//! Shapes mirror the wire format previously used by `dsh-rs` so existing
//! projections and adapters can migrate without a second serialization dialect.

mod cancel;
mod message;
mod prompt;
mod prompt_turn;
mod tool_contract;

pub use cancel::CancelToken;
pub use message::{
    ArtifactReceipt, AutomationResultMetadata, AutomationRunOutcome, CallId,
    ContentBlock, Message, MessageId, MessageSource, Role,
};
pub use prompt::{
    AttachmentReference, ContextReference, MAX_SKILL_INVOCATIONS, PromptQuote,
    PromptQuoteRole, PromptSubmission, SkillInvocationRef,
};
pub use prompt_turn::{ApprovedShellCall, PromptTurn};
pub use tool_contract::{
    TodoItem, TodoSink, TodoStatus, ToolCallArgs, ToolExecutionResult,
    ToolRunContext, ToolSchema,
};
