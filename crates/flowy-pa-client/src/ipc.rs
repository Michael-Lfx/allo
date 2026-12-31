//! Named desktop command boundary. The host owns one instance per authorized window.
use crate::{
    gateway,
    session::SessionGate,
    uploads::UploadError,
    usage::{Period, Usage},
    workspace,
};
use flowy_account::{AuthClient, AvailableModels};
use flowy_pa_harness::InputError;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::broadcast;

type Choose =
    Box<dyn FnOnce(&str) -> Result<Vec<PathBuf>, &'static str> + Send>;

pub use flowy_pa_harness::{
    ConnectionState, Connector, Presentation, ProjectTarget, Proposal,
};
pub type ShowCard =
    Arc<dyn Fn(&str, &Presentation) -> Result<String, String> + Send + Sync>;
pub type ConnectorList =
    Arc<dyn Fn(&str) -> Result<Vec<Connector>, String> + Send + Sync>;
pub type FolderCheck = Arc<dyn Fn(&str, &ProjectTarget) -> bool + Send + Sync>;
pub type CheckDraft =
    Arc<dyn Fn(&str, &str, u64, &Value) -> Proposal + Send + Sync>;

/// Optional native capabilities. No v1 request can enable them.
#[derive(Default)]
pub struct ChatHost {
    pub reactions: bool,
    pub connectors: Option<ConnectorList>,
    pub present: Option<ShowCard>,
    pub topic_folder: Option<FolderCheck>,
    pub proposal: Option<CheckDraft>,
}
pub struct PaIpc {
    pub(crate) gate: Arc<SessionGate>,
}

enum Command {
    Session,
    Begin,
    Finish,
    Logout,
    Capabilities,
    Usage,
    Snapshot,
    InputSubmit,
    InputGet,
    Messages,
    Select,
    Accept,
    UploadGet,
    Cancel,
    UploadOpen,
    Library,
    AssetOpen,
    Schedules,
    ScheduleSave,
    BriefHistory,
    BriefSettings,
    BriefConfigure,
    BriefGenerate,
    BriefGet,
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
    Changed(u64),
    Unconfirmed,
    Input(InputError),
    Upload(UploadError),
}

impl From<UploadError> for Failure {
    fn from(error: UploadError) -> Self {
        Self::Upload(error)
    }
}

impl From<InputError> for Failure {
    fn from(error: InputError) -> Self {
        Self::Input(error)
    }
}

impl Failure {
    fn error(self, command: &Command, body: &Value) -> Value {
        let (code, action) = match &self {
            Self::StaleEpoch => ("STALE_EPOCH", "refresh"),
            Self::AuthRequired => ("AUTH_REQUIRED", "signIn"),
            Self::Forbidden => ("FORBIDDEN", "none"),
            Self::InvalidInput => ("INVALID_INPUT", "edit"),
            Self::Unsupported => ("UNSUPPORTED", "none"),
            Self::Unavailable => ("UNAVAILABLE", "refresh"),
            Self::NotFound => ("NOT_FOUND", "refresh"),
            Self::CursorExpired => ("CURSOR_EXPIRED", "refresh"),
            Self::Changed(_) => ("STALE_REVISION", "lookup"),
            Self::Unconfirmed => ("UNCONFIRMED", "lookup"),
            Self::Upload(error) => (
                error.code(),
                match error {
                    UploadError::Unsupported
                    | UploadError::PreviewLimit
                    | UploadError::Forbidden => "none",
                    UploadError::InvalidInput => "edit",
                    UploadError::Unconfirmed | UploadError::Conflict => {
                        "lookup"
                    }
                    _ => "refresh",
                },
            ),
            Self::Input(error) => (
                error.code(),
                match error {
                    InputError::Unconfirmed | InputError::Conflict => "lookup",
                    InputError::Unsupported => "none",
                    InputError::InvalidInput => "edit",
                    _ => "refresh",
                },
            ),
        };
        let scope = match (&self, command) {
            (Self::StaleEpoch | Self::AuthRequired, _) => "session",
            (_, Command::Usage) => "usage",
            (
                _,
                Command::BriefSettings
                | Command::BriefConfigure
                | Command::BriefGenerate
                | Command::BriefGet,
            ) => "app",
            (
                _,
                Command::Schedules
                | Command::ScheduleSave
                | Command::BriefHistory,
            ) => "app",
            (Self::NotFound, Command::Capabilities)
            | (
                Self::Input(
                    InputError::StaleRevision(_) | InputError::StaleWait,
                ),
                _,
            )
            | (_, Command::Messages) => "task",
            (_, Command::InputSubmit | Command::InputGet) => "input",
            (
                _,
                Command::Select
                | Command::Accept
                | Command::UploadGet
                | Command::Cancel
                | Command::UploadOpen
                | Command::Library
                | Command::AssetOpen,
            ) => "asset",
            _ => "session",
        };
        let mut error = json!({"code":code,"messageKey":format!("pa.error.{}",code.to_ascii_lowercase()),
            "scope":scope,"inputId":null,"taskId":null,"revision":null,"intake":"notApplicable","action":action});
        if let Self::Changed(current) = self {
            error["revision"] = json!(current.to_string());
        }
        if let Self::Input(input) = self {
            error["intake"] = json!(input.intake());
            error["inputId"] = json!(body["inputId"].as_str().filter(|key| {
                uuid::Uuid::try_parse(key).is_ok_and(|id| {
                    id.get_version_num() == 7
                        && id.get_variant() == uuid::Variant::RFC4122
                        && id.to_string() == **key
                })
            }));
            if input != InputError::Conflict {
                error["taskId"] = json!(id(&body["taskId"]).ok());
                error["revision"] = match input {
                    InputError::StaleRevision(current) => {
                        json!(current.to_string())
                    }
                    _ => json!(
                        body["expectedRevision"]
                            .as_str()
                            .filter(|s| !s.is_empty()
                                && s.bytes().all(|d| d.is_ascii_digit()))
                    ),
                };
            }
        }
        error
    }
}

impl PaIpc {
    pub fn new(root: PathBuf) -> Self {
        Self::with_auth(root, AuthClient::from_env())
    }

    /// Bind the native host once. Only the committed notice ID crosses this
    /// boundary. An error means its delivery acknowledgement is unknown.
    #[must_use]
    pub fn on_notification(
        &self,
        send: impl Fn(&str) -> Result<bool, String> + Send + Sync + 'static,
    ) -> bool {
        self.gate.workspace.notify.set(Box::new(send)).is_ok()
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

    pub async fn pa_input_submit(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::InputSubmit, request).await
    }
    pub async fn pa_input_get(&self, request: Value) -> Result<Value, String> {
        self.run(Command::InputGet, request).await
    }
    pub async fn pa_messages_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Messages, request).await
    }
    pub async fn pa_upload_accept(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Accept, request).await
    }
    pub async fn pa_upload_get(&self, request: Value) -> Result<Value, String> {
        self.run(Command::UploadGet, request).await
    }
    pub async fn pa_upload_cancel(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Cancel, request).await
    }
    pub async fn pa_upload_open(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::UploadOpen, request).await
    }
    pub async fn pa_library_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Library, request).await
    }
    pub async fn pa_asset_open(&self, request: Value) -> Result<Value, String> {
        self.run(Command::AssetOpen, request).await
    }
    pub async fn pa_schedules_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::Schedules, request).await
    }
    pub async fn pa_schedule_save(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::ScheduleSave, request).await
    }
    pub async fn pa_brief_history(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::BriefHistory, request).await
    }
    pub async fn pa_brief_settings_get(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::BriefSettings, request).await
    }
    pub async fn pa_brief_settings_save(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::BriefConfigure, request).await
    }
    pub async fn pa_brief_generate(
        &self,
        request: Value,
    ) -> Result<Value, String> {
        self.run(Command::BriefGenerate, request).await
    }
    pub async fn pa_brief_get(&self, request: Value) -> Result<Value, String> {
        self.run(Command::BriefGet, request).await
    }
    pub async fn pa_upload_select<F>(
        &self,
        request: Value,
        choose: F,
    ) -> Result<Value, String>
    where
        F: FnOnce(&str) -> Result<Vec<PathBuf>, &'static str> + Send + 'static,
    {
        self.run_with(Command::Select, request, Some(Box::new(choose)))
            .await
    }

    pub fn selection_epoch(&self) -> Option<String> {
        self.gate.visible_epoch()
    }

    pub async fn dropped(
        &self,
        epoch: String,
        paths: Vec<PathBuf>,
    ) -> Option<Value> {
        let gate = self.gate.clone();
        tokio::task::spawn_blocking(move || {
            gate.authorized(&epoch).ok()?;
            let selected = gate.workspace.select(&epoch, paths).ok()?;
            gate.authorized(&epoch).ok()?;
            Some(json!({"v":1,"epoch":epoch,"selections":selected}))
        })
        .await
        .ok()?
    }

    async fn run(
        &self,
        command: Command,
        request: Value,
    ) -> Result<Value, String> {
        self.run_with(command, request, None).await
    }
    async fn run_with(
        &self,
        command: Command,
        request: Value,
        choose: Option<Choose>,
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
            let scoped_usage = matches!(command, Command::Usage)
                && (request["body"].get("briefMessageId").is_some()
                    || request["body"].get("detail").is_some());
            if (scoped_usage
                || matches!(
                    command,
                    Command::Begin
                        | Command::Finish
                        | Command::Logout
                        | Command::InputSubmit
                        | Command::Select
                        | Command::Accept
                        | Command::Cancel
                        | Command::BriefConfigure
                        | Command::BriefGenerate
                        | Command::ScheduleSave
                ))
                && request.as_object().is_some_and(|object| object.len() != 4)
            {
                return Ok(command.reply(&request, Err(Failure::InvalidInput)));
            }
            let result = command.execute(
                &gate,
                request["epoch"].as_str(),
                &request["body"],
                choose,
            );
            Ok(command.reply(&request, result))
        })
        .await
        .map_err(|_| "command unavailable".to_owned())?
    }
}

pub(crate) fn id(value: &Value) -> Result<&str, Failure> {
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
            Err(error) => reply["error"] = error.error(self, &request["body"]),
        }
        reply
    }

    fn execute(
        &self,
        gate: &Arc<SessionGate>,
        epoch: Option<&str>,
        body: &Value,
        choose: Option<Choose>,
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
            Self::Begin | Self::Finish | Self::Logout => {
                Err(Failure::InvalidInput)
            }
            _ => {
                let active = gate.authorized(epoch)?;
                let result =
                    self.read(gate, body, epoch, &active.access_token, choose);
                // Even a failed query may finish after sign-out or same-account re-login.
                gate.authorized(epoch)?;
                result
            }
        }
    }

    fn read(
        &self,
        gate: &Arc<SessionGate>,
        body: &Value,
        epoch: &str,
        token: &str,
        choose: Option<Choose>,
    ) -> Result<Value, Failure> {
        let workspace = &gate.workspace;
        let fields = body.as_object().ok_or(Failure::InvalidInput)?.len();
        let snapshot = || workspace.snapshot(gate, epoch);
        match self {
            Self::BriefSettings => workspace.brief_settings(gate, epoch, body),
            Self::BriefConfigure => {
                workspace.configure_brief(gate, epoch, body)
            }
            Self::BriefGenerate => workspace.generate_brief(gate, epoch, body),
            Self::BriefGet => workspace.get_brief(gate, epoch, body),
            Self::Schedules => workspace.schedules(gate, epoch, body),
            Self::ScheduleSave => workspace.save_schedule(gate, epoch, body),
            Self::BriefHistory => workspace.brief_history(gate, epoch, body),
            Self::InputSubmit => {
                let input = serde_json::from_value(body.clone())
                    .map_err(|_| Failure::Input(InputError::InvalidInput))?;
                workspace.submit(gate, epoch, input)
            }
            Self::InputGet => {
                workspace.receipt(gate, epoch, id(&body["inputId"])?)
            }
            Self::Messages => {
                let (seq, view) = snapshot()?;
                workspace::messages(&view, seq, epoch, body)
            }
            Self::Select if fields == 1 => {
                let source = id(&body["source"])?;
                if !matches!(source, "picker" | "paste") {
                    return Err(Failure::InvalidInput);
                }
                let paths = choose.ok_or(Failure::Unavailable)?(source)
                    .map_err(|_| Failure::Unavailable)?;
                gate.authorized(epoch)?;
                Ok(json!({"selections":workspace.select(epoch,paths)?}))
            }
            Self::Accept if fields == 2 => Ok(json!(workspace.files.accept(
                "main",
                epoch,
                id(&body["uploadId"])?,
                id(&body["selectionId"])?
            )?)),
            Self::UploadGet => {
                Ok(json!(workspace.files.get(id(&body["uploadId"])?)?))
            }
            Self::Cancel if fields == 1 => Ok(json!(
                workspace.files.cancel_from(id(&body["uploadId"])?, || {
                    snapshot()
                        .map(|(_, view)| view)
                        .map_err(|_| UploadError::Unavailable)
                })?
            )),
            Self::UploadOpen => Ok(json!(workspace.files.open_from(
                &snapshot()?.1,
                id(&body["messageId"])?,
                id(&body["uploadId"])?
            )?)),
            Self::AssetOpen => workspace.asset(
                gate,
                epoch,
                id(&body["parentId"])?,
                id(&body["assetId"])?,
            ),
            Self::Library => {
                let query = match body
                    .get("query")
                    .ok_or(Failure::InvalidInput)?
                {
                    Value::Null => None,
                    value => Some(value.as_str().ok_or(Failure::InvalidInput)?),
                };
                let cursor = body.get("cursor").ok_or(Failure::InvalidInput)?;
                let (seq, view) = snapshot()?;
                let rows = workspace
                    .files
                    .library_from(&view, query)?
                    .into_iter()
                    .map(|item| json!(item))
                    .collect();
                workspace::page(
                    rows,
                    epoch,
                    seq,
                    json!(["library", query]),
                    Some(cursor),
                )
            }
            Self::Usage => {
                let brief = body.get("briefMessageId");
                let trend = body["detail"] == "trend";
                let tasks = body["detail"] == "tasks";
                if fields != 1 + usize::from(brief.is_some() || trend || tasks)
                    || body.get("period").is_none()
                {
                    return Err(Failure::InvalidInput);
                }
                let period = match id(&body["period"])? {
                    "month" => Period::Month,
                    "days14" => Period::Days14,
                    "all" => Period::All,
                    _ => return Err(Failure::Unsupported),
                };
                if tasks {
                    return workspace.task_usage(gate, epoch, period);
                }
                if let Some(message) = brief {
                    return workspace.brief_usage(
                        gate,
                        gate.store.root(),
                        epoch,
                        id(message)?,
                        period,
                    );
                }
                Ok(json!(
                    Usage::load(
                        &gate.auth,
                        || gate.authorized(epoch),
                        period,
                        None,
                        trend
                    )
                    .map_err(|error| error.or_auth(Failure::AuthRequired))?
                    .0
                ))
            }
            Self::Capabilities => {
                let task = body.get("taskId").ok_or(Failure::InvalidInput)?;
                if !task.is_null() {
                    let key = id(task)?;
                    if !snapshot()?.1.tasks.iter().any(|item| item.id == key) {
                        return Err(Failure::NotFound);
                    }
                }
                gate.authorized(epoch)?;
                let catalog = workspace.current_catalog(gate, epoch, token)?;
                Ok(capability_view(
                    task,
                    catalog.as_ref(),
                    workspace.web_search.is_some(),
                ))
            }
            Self::Snapshot => {
                if let Some(cursor) = body.get("cursor") {
                    id(cursor)?;
                }
                let (seq, view) = snapshot()?;
                workspace::tasks(&view, seq, epoch, body)
            }
            _ => Err(Failure::InvalidInput),
        }
    }
}

fn capability_view(
    task: &Value,
    catalog: Option<&AvailableModels>,
    discovery: bool,
) -> Value {
    let capabilities = catalog.map(gateway::capabilities);
    // Both tools require a text route. Discovery is separately registered.
    let fetch = capabilities.map(|(text, _)| text);
    json!({"taskId":task,"features":{
        "text":feature(capabilities.map(|(text,_)|text)),
        "vision":feature(capabilities.and_then(|(_,vision)|vision)),
        "upload":feature(Some(true)),"parseText":feature(Some(true)),
        "search":feature(if discovery{fetch}else{None}),"fetch":feature(fetch)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_wire_preserves_large_token_counts_and_missing_cache() {
        let row: flowy_account::ModelCallItem = serde_json::from_str(
            r#"{"chat_id":1,"prompt_tokens":9007199254740993,"completion_tokens":7}"#,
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
        let view =
            capability_view(&input["body"]["taskId"], Some(&catalog), false);
        assert_eq!(view["features"]["text"]["state"], "available");
        assert_eq!(view["features"]["vision"]["state"], "denied");
        let response = Command::Capabilities.reply(&input, Ok(view));
        println!(
            "\npa_case={}",
            json!({"caseId":"M1","command":"pa_capabilities_get","response":response})
        );
    }
}
