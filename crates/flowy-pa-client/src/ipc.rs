//! Named desktop command boundary. The host owns one instance per authorized window.
use crate::{gateway, session::SessionGate, uploads::AssetRef, usage::Usage};
use flowy_account::{AuthClient, AvailableModels};
use flowy_pa_harness::{Harness, Snapshot};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::broadcast;

pub struct PaIpc {
    gate: Arc<SessionGate>,
}

enum Command {
    Session,
    Begin,
    Finish,
    Logout,
    Capabilities,
    Usage,
    Snapshot,
}

pub(crate) enum Failure {
    StaleEpoch,
    AuthRequired,
    Forbidden,
    InvalidInput,
    Unsupported,
    Unavailable,
    NotFound,
    CursorExpired,
}

impl Failure {
    fn error(self, command: &Command) -> Value {
        let (code, action) = match self {
            Self::StaleEpoch => ("STALE_EPOCH", "refresh"),
            Self::AuthRequired => ("AUTH_REQUIRED", "signIn"),
            Self::Forbidden => ("FORBIDDEN", "none"),
            Self::InvalidInput => ("INVALID_INPUT", "edit"),
            Self::Unsupported => ("UNSUPPORTED", "none"),
            Self::Unavailable => ("UNAVAILABLE", "refresh"),
            Self::NotFound => ("NOT_FOUND", "refresh"),
            Self::CursorExpired => ("CURSOR_EXPIRED", "refresh"),
        };
        let scope = match (&self, command) {
            (Self::StaleEpoch | Self::AuthRequired, _) => "session",
            (_, Command::Usage) => "usage",
            (Self::NotFound, Command::Capabilities) => "task",
            _ => "session",
        };
        json!({"code":code,"messageKey":format!("pa.error.{}",code.to_ascii_lowercase()),
            "scope":scope,"inputId":null,"taskId":null,"revision":null,"intake":"notApplicable","action":action})
    }
}

impl PaIpc {
    pub fn new(root: PathBuf) -> Self {
        Self::with_auth(root, AuthClient::from_env())
    }

    pub fn with_auth(root: PathBuf, auth: AuthClient) -> Self {
        Self {
            gate: Arc::new(SessionGate::new(root, auth)),
        }
    }

    /// Invalidate window-bound requests and challenges without ending the account session.
    pub fn window_closed(&self) {
        self.gate.window_closed();
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.gate.events.subscribe()
    }

    pub async fn pa_session_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Session, request).await
    }
    pub async fn pa_login_begin(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Begin, request).await
    }
    pub async fn pa_login_finish(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Finish, request).await
    }
    pub async fn pa_logout(&self, request: Value) -> Result<Value, String> {
        self.run(Command::Logout, request).await
    }
    pub async fn pa_capabilities_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Capabilities, request).await
    }
    pub async fn pa_usage_get(&self, request: Value) -> Result<Value, String> {
        self.run(Command::Usage, request).await
    }
    pub async fn pa_snapshot_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Snapshot, request).await
    }

    async fn run(
        &self,
        command: Command,
        request: Value,
    ) -> Result<Value, String> {
        let gate = self.gate.clone();
        tokio::task::spawn_blocking(move || {
            let valid = request["v"].as_u64() == Some(1)
                && id(&request["requestId"]).is_ok()
                && request["body"].is_object()
                && (id(&request["epoch"]).is_ok()
                    || (matches!(command, Command::Session)
                        && request.get("epoch") == Some(&Value::Null)));
            if !valid {
                return Err("invalid request envelope".to_owned());
            }
            gate.register(
                request["requestId"].as_str().ok_or("invalid request id")?,
            )?;
            if matches!(
                command,
                Command::Begin | Command::Finish | Command::Logout
            ) && request.as_object().is_some_and(|object| object.len() != 4)
            {
                return Ok(command.reply(&request, Err(Failure::InvalidInput)));
            }
            let result = command.execute(
                &gate,
                request["epoch"].as_str(),
                &request["body"],
            );
            Ok(command.reply(&request, result))
        })
        .await
        .map_err(|_| "command unavailable".to_owned())?
    }
}

fn id(value: &Value) -> Result<&str, Failure> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(Failure::InvalidInput)
}

impl Command {
    fn reply(&self, request: &Value, result: Result<Value, Failure>) -> Value {
        let mut reply = json!({"v":1,"requestId":request["requestId"],"epoch":request["epoch"],"ok":result.is_ok()});
        match result {
            Ok(data) => reply["data"] = data,
            Err(error) => reply["error"] = error.error(self),
        }
        reply
    }

    fn execute(
        &self,
        gate: &SessionGate,
        epoch: Option<&str>,
        body: &Value,
    ) -> Result<Value, Failure> {
        let fields = body.as_object().ok_or(Failure::InvalidInput)?;
        if matches!(self, Self::Session) {
            return gate.confirm(epoch);
        }
        let epoch = epoch.ok_or(Failure::StaleEpoch)?;
        match self {
            Self::Begin if fields.len() == 1 => {
                gate.begin(epoch, id(&body["email"])?)
            }
            Self::Finish if fields.len() == 2 => gate.finish(
                epoch,
                id(&body["challengeId"])?,
                id(&body["code"])?,
            ),
            Self::Logout if fields.is_empty() => gate.logout(epoch),
            Self::Capabilities | Self::Usage | Self::Snapshot => {
                let active = gate.authorized(epoch)?;
                let result = self.read(gate, body, epoch, &active.access_token);
                // Even a failed query may finish after sign-out or same-account re-login.
                gate.authorized(epoch)?;
                result
            }
            _ => Err(Failure::InvalidInput),
        }
    }

    fn read(
        &self,
        gate: &SessionGate,
        body: &Value,
        epoch: &str,
        token: &str,
    ) -> Result<Value, Failure> {
        match self {
            Self::Usage => {
                if id(&body["period"])? != "month" {
                    return Err(Failure::Unsupported);
                }
                let balance = gate.auth.credits_balance(token).ok();
                Ok(json!(Usage::from_balance(balance)))
            }
            Self::Capabilities => {
                let task = body.get("taskId").ok_or(Failure::InvalidInput)?;
                if !task.is_null() {
                    let key = id(task)?;
                    if !snapshot(gate)?.tasks.iter().any(|item| item.id == key)
                    {
                        return Err(Failure::NotFound);
                    }
                }
                gate.authorized(epoch)?;
                let catalog = gate.auth.available_models(token).ok();
                Ok(capability_view(task, catalog.as_ref()))
            }
            Self::Snapshot => {
                if let Some(cursor) = body.get("cursor") {
                    id(cursor)?;
                    return Err(Failure::CursorExpired);
                }
                Ok(project(snapshot(gate)?))
            }
            _ => Err(Failure::InvalidInput),
        }
    }
}

fn capability_view(task: &Value, catalog: Option<&AvailableModels>) -> Value {
    let capabilities = catalog.map(gateway::capabilities);
    json!({"taskId":task,"features":{
        "text":feature(capabilities.map(|(text,_)|text)),
        "vision":feature(capabilities.and_then(|(_,vision)|vision)),
        "upload":feature(None),"parseText":feature(None),
        "search":feature(None),"fetch":feature(None)
    }})
}

fn feature(available: Option<bool>) -> Value {
    match available {
        Some(true) => json!({"state":"available","reasonKey":null}),
        Some(false) => {
            json!({"state":"denied","reasonKey":"pa.feature.denied"})
        }
        None => json!({"state":"unknown","reasonKey":"pa.feature.checking"}),
    }
}

fn snapshot(gate: &SessionGate) -> Result<Snapshot, Failure> {
    Harness::read_snapshot(gate.store.root(), "local-workspace")
        .map_err(|_| Failure::Unavailable)
}

fn project(view: Snapshot) -> Value {
    let tasks=view.tasks.iter().map(|task| {
        let state=match task.status.as_str(){
            "done"=>"finished",
            "queued"|"running"|"paused"|"waiting"|"stopped"|"failed"|"finished"=>task.status.as_str(),
            _=>"unknown",
        };
        let latest=view.messages.iter().rev().find_map(|message|{
            let parent=message.reply_to.as_deref()?;
            let asset=message.assets.iter().find(|asset|asset.task==task.id && asset.revision==task.revision)?;
            Some(AssetRef::new(parent,asset))
        });
        json!({"taskId":task.id,"sourceId":task.source,"title":task.title,
            "revision":task.revision.to_string(),"received":task.received.to_string(),
            "state":state,"progress":task.progress,"waiting":null,"latest":latest})
    }).collect::<Vec<_>>();
    json!({"seq":"0","mainChatId":"main","tasks":tasks,"nextCursor":null})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_wire_preserves_large_token_counts_and_missing_cache() {
        let row: flowy_account::ModelCallItem = serde_json::from_str(
            r#"{"prompt_tokens":9007199254740993,"completion_tokens":7}"#,
        )
        .unwrap();
        let usage = Usage::from_balance(Some(0)).with_calls(&[row], true);
        let request = json!({
            "v":1,"requestId":uuid::Uuid::now_v7().to_string(),
            "epoch":uuid::Uuid::now_v7().to_string(),"body":{"period":"month"}
        });
        let response = Command::Usage.reply(&request, Ok(json!(usage)));
        let data = &response["data"];
        assert_eq!(
            data["inputTokens"],
            json!({"state":"complete","value":"9007199254740993"})
        );
        assert_eq!(
            data["outputTokens"],
            json!({"state":"complete","value":"7"})
        );
        assert_eq!(
            data["cachedTokens"],
            json!({"state":"unknown","value":null})
        );
        println!(
            "\npa_case={}",
            json!({"caseId":"U1","command":"pa_usage_get","response":response})
        );
    }

    #[test]
    fn explicitly_denied_vision_keeps_confirmed_text_available() {
        let catalog=flowy_account::parse_available_models(&json!({
            "cloud":[{"id":"AIPC-qwen3.8-flash","minTierLevel":0,
                "supportsVision":false,"endpoint":format!("{}/v1",flowy_account::DEFAULT_BASE_URL)}],
            "effectiveModelTier":1,
        })).unwrap();
        let input = json!({"v":1,"requestId":uuid::Uuid::now_v7().to_string(),
            "epoch":uuid::Uuid::now_v7().to_string(),"body":{"taskId":"synthetic-task"}});
        let view = capability_view(&input["body"]["taskId"], Some(&catalog));
        assert_eq!(view["features"]["text"]["state"], "available");
        assert_eq!(view["features"]["vision"]["state"], "denied");
        let response = Command::Capabilities.reply(&input, Ok(view));
        println!(
            "\npa_case={}",
            json!({"caseId":"M1","command":"pa_capabilities_get","response":response})
        );
    }
}
