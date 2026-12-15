//! Keep bounded, model-visible issues separate from host and filesystem errors.
use flowy_agent_core::ToolExecutionResult;
use serde_json::{Value, json};

#[derive(Debug)]
pub enum Failure {
    Host(String),
    Blocked(Value),
    Reconcile(&'static str),
}
impl From<String> for Failure {
    fn from(message: String) -> Self {
        if let Ok(value) = serde_json::from_str::<Value>(&message)
            && value["status"] == "blocked"
            && value["side_effect"] == "none"
        {
            return Self::Blocked(value);
        }
        Self::Host(message)
    }
}
impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Host(message.to_owned())
    }
}
impl Failure {
    pub fn blocked(code: &str, action: &str) -> Self {
        Self::Blocked(
            json!({"status":"blocked","stage":"preflight","side_effect":"none","issues":[{"code":code,"next_action":action}],"truncated":false}),
        )
    }
    pub fn result(
        self,
        validate_only: bool,
        fallback: &str,
    ) -> ToolExecutionResult {
        match self {
            Self::Host(message) => {
                ToolExecutionResult::error(fallback, message)
            }
            Self::Reconcile(effect) => {
                let detail = json!({
                    "status": "reconcile",
                    "stage": "committing",
                    "side_effect": effect,
                    "next_action": "reconcile_output"
                });
                ToolExecutionResult::error("COMMIT_FAILED", detail.to_string())
            }
            Self::Blocked(value) if validate_only => {
                ToolExecutionResult::success_value(value)
            }
            Self::Blocked(value) => {
                let code =
                    value["issues"][0]["code"].as_str().unwrap_or(fallback);
                ToolExecutionResult::error(code, value.to_string())
            }
        }
    }
}
