//! One local history per OS user. A live account adds execution to the same history.
use crate::{
    client::open_account_harness,
    gateway::{Gateway, capabilities},
    ipc::{Failure, id},
    session::SessionGate,
    uploads::{AssetRef, Selection, Uploads},
};
use flowy_account::AvailableModels;
use flowy_pa_harness::{Harness, Input, InputError, InputKind, Snapshot};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::runtime::Handle;

const OWNER: &str = "local-workspace";
mod actions;
mod brief;
mod calendar;
mod chat_host;
mod commands;
mod locations;
mod plans;
mod projects;
mod skills;
mod sources;
mod usage;

pub(crate) struct Running {
    pub(crate) gateway: Gateway,
    harness: Harness,
    work: crate::due::WorkspaceWork,
    pending: brief::Pending,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.gateway.revoke();
    }
}

impl Running {
    pub(crate) fn wire_memory(self: &Arc<Self>) -> Result<(), Failure> {
        let active = Arc::downgrade(self);
        self.harness
            .register_personal_memory(
                self.gateway.owner().to_owned(),
                Arc::new(move || {
                    active.upgrade().is_some_and(|r| !r.gateway.is_revoked())
                }),
            )
            .map_err(|_| Failure::Unavailable)?;
        Ok(())
    }

    pub(crate) fn open(gateway: Gateway, root: &Path) -> Result<Self, Failure> {
        let harness = open_account_harness(&gateway, root, &Handle::current())
            .map_err(|_| Failure::Unavailable)?;
        Self::bind(gateway, harness)
    }

    fn bind(gateway: Gateway, harness: Harness) -> Result<Self, Failure> {
        let work = crate::due::WorkspaceWork::bind(&harness, gateway.clone())
            .map_err(|_| Failure::Unavailable)?;
        Ok(Self {
            gateway,
            harness,
            work,
            pending: Default::default(),
        })
    }

    pub(crate) fn watch(self: &Arc<Self>, gate: &Arc<SessionGate>) {
        let runtime = Arc::downgrade(self);
        let session = Arc::downgrade(gate);
        let mut calendar = calendar::Calendar::new();
        tokio::spawn(async move {
            let mut cursor = Some(0);
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                let (Some(running), Some(gate)) =
                    (runtime.upgrade(), session.upgrade())
                else {
                    break;
                };
                calendar.tick(&gate, &running).await;
                let observed = tokio::task::spawn_blocking(move || {
                    if running.gateway.is_revoked() {
                        return None;
                    }
                    let changed =
                        running.harness.snapshot_since(&mut cursor).ok()?;
                    if let Some(view) = changed {
                        gate.workspace.sources.retain_active(&view);
                        gate.notify(&running, cursor?);
                    }
                    Some(cursor)
                })
                .await;
                match observed {
                    Ok(Some(next)) => cursor = next,
                    _ => break,
                }
            }
        });
    }
}

#[derive(Default)]
struct CatalogOrder {
    issued: u64,
    applied: u64,
    latest: Option<AvailableModels>,
}

type Notify = Box<dyn Fn(&str) -> Result<bool, String> + Send + Sync>;

pub(crate) struct Workspace {
    pub(crate) notify: std::sync::OnceLock<Notify>,
    #[cfg(test)]
    restore_checked: tokio::sync::Notify,
    pub(crate) files: Uploads,
    sources: sources::Sources,
    projects_root: PathBuf,
    chat_host: std::sync::OnceLock<Arc<crate::ipc::ChatHost>>,
    interpreter: std::sync::OnceLock<commands::Interpreter>,
    confirm_watch: std::sync::OnceLock<plans::ConfirmWatch>,
    choose_project: std::sync::OnceLock<projects::ChooseProject>,
    choose_file: std::sync::OnceLock<locations::ChooseFile>,
    web_http: flowy_http::safe_http::SafeHttpClient,
    pub(crate) web_search: Option<crate::web_tools::SearchService>,
    // Serialize acquisition of the sole owner. No account or picker I/O inside.
    owner: Mutex<CatalogOrder>,
    catalog:
        fn(
            &flowy_account::AuthClient,
            &str,
        )
            -> Result<flowy_account::AvailableModels, flowy_account::AuthError>,
}

impl Workspace {
    pub(crate) fn new(root: &Path) -> Self {
        let web_http =
            flowy_http::safe_http::SafeHttpClient::new(Default::default());
        Self {
            files: Uploads::new(root),
            notify: Default::default(),
            #[cfg(test)]
            restore_checked: Default::default(),
            sources: sources::Sources::default(),
            projects_root: root.join("projects"),
            chat_host: Default::default(),
            interpreter: Default::default(),
            confirm_watch: Default::default(),
            choose_project: Default::default(),
            choose_file: Default::default(),
            web_search: crate::web_tools::discovery(web_http.clone()),
            web_http,
            owner: Mutex::default(),
            catalog: flowy_account::AuthClient::available_models,
        }
    }

    pub(crate) fn select(
        &self,
        epoch: &str,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<Selection>, Failure> {
        paths
            .iter()
            .map(|path| {
                self.files
                    .select("main", epoch, path)
                    .map_err(Failure::Upload)
            })
            .collect()
    }

    pub(crate) fn snapshot(
        &self,
        gate: &SessionGate,
        epoch: &str,
    ) -> Result<(u64, Snapshot), Failure> {
        let _guard = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        if let Some(active) = gate.running(epoch)? {
            let mut cursor = None;
            let view = active
                .harness
                .snapshot_since(&mut cursor)
                .map_err(|_| Failure::Unavailable)?
                .ok_or(Failure::Unavailable)?;
            return Ok((cursor.ok_or(Failure::Unavailable)?, view));
        }
        Harness::read_snapshot(gate.store.root(), OWNER)
            .map(|view| (0, view))
            .map_err(|_| Failure::Unavailable)
    }

    pub(crate) fn asset(
        &self,
        gate: &SessionGate,
        epoch: &str,
        parent: &str,
        asset: &str,
    ) -> Result<Value, Failure> {
        let (_, snapshot) = self.snapshot(gate, epoch)?;
        let preview =
            self.files.asset_open_from(&snapshot, parent, asset, || {
                let _guard =
                    self.owner.lock().map_err(|_| "unavailable".to_owned())?;
                if let Some(active) =
                    gate.running(epoch).map_err(|_| "inactive".to_owned())?
                {
                    active.harness.read_document(parent, asset)
                } else {
                    Harness::read_closed_document(
                        gate.store.root(),
                        OWNER,
                        parent,
                        asset,
                    )
                }
            })?;
        Ok(json!(preview))
    }

    pub(crate) fn receipt(
        &self,
        gate: &SessionGate,
        epoch: &str,
        key: &str,
    ) -> Result<Value, Failure> {
        let receipt = if let Some(active) = gate.running(epoch)? {
            active.harness.input_get(key)
        } else {
            self.snapshot(gate, epoch)
                .map_err(|_| Failure::Input(InputError::Unconfirmed))?
                .1
                .input_get(key)
        }?;
        Ok(json!(receipt))
    }

    // Both IPC entry points refresh the same grants. A slow response may
    // use a newer decision, but cannot undo it. Never hold owner across HTTP.
    fn refresh(
        &self,
        gate: &SessionGate,
        epoch: &str,
        token: &str,
    ) -> Result<std::sync::MutexGuard<'_, CatalogOrder>, Failure> {
        self.refresh_bound(gate, token, || {
            gate.authorized(epoch)?;
            Ok(gate.running(epoch)?.map(|r| r.gateway.clone()))
        })
    }

    fn dispatch_allowed(&self, gate: &SessionGate, running: &Running) -> bool {
        let Ok(session) = gate.background(running) else {
            return false;
        };
        self.refresh_bound(gate, &session.access_token, || {
            gate.background(running)?;
            Ok(Some(running.gateway.clone()))
        })
        .is_ok()
            && running.gateway.has_route()
    }

    fn refresh_bound(
        &self,
        gate: &SessionGate,
        token: &str,
        current: impl FnOnce() -> Result<Option<Gateway>, Failure>,
    ) -> Result<std::sync::MutexGuard<'_, CatalogOrder>, Failure> {
        let sequence = {
            let mut state =
                self.owner.lock().map_err(|_| Failure::Unavailable)?;
            state.issued =
                state.issued.checked_add(1).ok_or(Failure::Unavailable)?;
            state.issued
        };
        let catalog = (self.catalog)(&gate.auth, token).ok();
        let mut state = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        let active = current()?;
        if sequence > state.applied {
            if let Some(active) = active {
                active.refresh_catalog(
                    catalog.as_ref().unwrap_or(&AvailableModels::default()),
                );
            }
            state.applied = sequence;
            state.latest = catalog;
        }
        Ok(state)
    }

    pub(crate) fn current_catalog(
        &self,
        gate: &SessionGate,
        epoch: &str,
        token: &str,
    ) -> Result<Option<AvailableModels>, Failure> {
        let order = self.refresh(gate, epoch, token)?;
        let mut snapshot = order.latest.clone();
        if let Some(catalog) = snapshot.as_mut()
            && gate
                .running(epoch)?
                .is_some_and(|running| !running.gateway.has_route())
        {
            catalog.cloud.clear();
        }
        Ok(snapshot)
    }

    pub(crate) fn submit(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        input: Input,
    ) -> Result<Value, Failure> {
        let (_, view) = self
            .snapshot(gate, epoch)
            .map_err(|_| Failure::Input(InputError::Unconfirmed))?;
        if let Some(receipt) = view.replay(&input)? {
            return Ok(json!(receipt));
        }
        // Stopping existing work or refusing an action needs no new model grant.
        if matches!(
            input.kind,
            InputKind::Pause | InputKind::Stop | InputKind::Decline
        ) && let Some(active) = gate.running(epoch)?
        {
            gate.authorized(epoch)?;
            return Ok(json!(active.harness.input_submit(input)?));
        }
        let session = gate.authorized(epoch)?;
        let active = {
            let order = self.refresh(gate, epoch, &session.access_token)?;
            let catalog = order
                .latest
                .as_ref()
                .ok_or(Failure::Input(InputError::Unavailable))?;
            let active = gate.running(epoch)?;
            if !capabilities(catalog).0 {
                return Err(Failure::Forbidden);
            }
            if let Some(running) = active {
                running
            } else {
                let gateway = Gateway::for_session(
                    &gate.auth,
                    gate.store.root(),
                    &session,
                    catalog,
                )
                .map_err(|_| Failure::Unavailable)?;
                gate.install(epoch, || {
                    Running::open(gateway, gate.store.root())
                })?
            }
        };
        gate.authorized(epoch)?;
        if active.gateway.is_revoked() {
            return Err(Failure::AuthRequired);
        }
        if !active.gateway.has_route() {
            return Err(Failure::Forbidden);
        }
        // Only local text parsing is offered. Unsupported formats carry metadata alone.
        let receipt = self.accept(gate, epoch, &active, input)?;
        Ok(json!(receipt))
    }
}

pub(crate) fn tasks(
    view: &Snapshot,
    seq: u64,
    epoch: &str,
    body: &Value,
) -> Result<Value, Failure> {
    let rows=view.tasks.iter().map(|task| {
        let state=match task.status.as_str(){
            "done"=>"finished",
            "queued"|"running"|"paused"|"waiting"|"stopped"|"failed"|"finished"=>task.status.as_str(),
            _=>"unknown",
        };
        let latest=view.messages.iter().rev().find_map(|message|{
            let parent=message.reply_to.as_deref()?;
            let asset=view.published_assets(message).find(|asset|asset.task==task.id && asset.revision==task.revision)?;
            Some(AssetRef::new(parent,asset))
        });
        let waiting=task.waiting.as_ref().map(|w|json!({"waitId":w.wait_id,"kind":w.kind,"prompt":w.prompt}));
        json!({"taskId":task.id,"sourceId":task.source,"title":task.title,
            "revision":task.revision.to_string(),"received":task.received.to_string(),
            "state":state,"progress":task.progress,"waiting":waiting,"latest":latest})
    }).collect();
    let data = page(rows, epoch, seq, json!(["tasks"]), body.get("cursor"))?;
    Ok(
        json!({"seq":seq.to_string(),"mainChatId":"main","tasks":data["items"],"nextCursor":data["nextCursor"]}),
    )
}

pub(crate) fn messages(
    view: &Snapshot,
    seq: u64,
    epoch: &str,
    body: &Value,
) -> Result<Value, Failure> {
    let task = required_nullable(body, "taskId")?;
    let target = task
        .map(|id| {
            view.tasks
                .iter()
                .find(|task| task.id == id)
                .ok_or(Failure::NotFound)
        })
        .transpose()?;
    let mut rows = Vec::new();
    for m in view.messages.iter().rev() {
        let forward = target
            .filter(|_| m.task_id.is_none())
            .and_then(|t| t.requests.iter().find(|r| r.parent == m.id));
        if m.task_id.as_deref() != task && forward.is_none() {
            continue;
        }
        // The open wait is already the task's question card.
        if m.origin == "work"
            && target.and_then(|t| t.waiting.as_ref()).is_some_and(|w| {
                w.kind == "information"
                    && Some(&w.wait_id) == m.wait_id.as_ref()
            })
        {
            continue;
        }
        let created = m.created_at.as_deref();
        let assets = view
            .published_assets(m)
            .filter(|_| forward.is_none())
            .map(|asset| {
                Ok(AssetRef::new(
                    m.reply_to.as_deref().ok_or(Failure::Unavailable)?,
                    asset,
                ))
            })
            .collect::<Result<Vec<_>, Failure>>()?;
        let (origin, text, uploads) = if let Some(request) = forward {
            ("forward", request.brief.as_str(), &request.upload_ids)
        } else {
            (m.origin.as_str(), m.text.as_str(), &m.upload_ids)
        };
        let turn = if forward.is_some() {
            None
        } else {
            m.turn_id.as_deref()
        };
        rows.push(json!({"messageId":m.id,"taskId":task,"turnId":turn,"replyTo":m.reply_to,"origin":origin,"text":text,"uploadIds":uploads,"assets":assets,"createdAt":created}));
    }
    let result = page(
        rows,
        epoch,
        seq,
        json!(["messages", task]),
        Some(body.get("cursor").ok_or(Failure::InvalidInput)?),
    )?;
    if result["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|m| m["createdAt"].is_null()))
    {
        return Err(Failure::Unavailable);
    }
    Ok(result)
}

pub(crate) fn required_nullable<'a>(
    body: &'a Value,
    key: &str,
) -> Result<Option<&'a str>, Failure> {
    match body.get(key).ok_or(Failure::InvalidInput)? {
        Value::Null => Ok(None),
        value => Ok(Some(id(value)?)),
    }
}

pub(crate) fn page(
    rows: Vec<Value>,
    epoch: &str,
    seq: u64,
    scope: Value,
    cursor: Option<&Value>,
) -> Result<Value, Failure> {
    const LIMIT: usize = 50;
    let boundary = |index: usize| {
        format!(
            "{:x}",
            Sha256::digest(json!([epoch, seq, scope, index, rows]).to_string())
        )
    };
    let start = if let Some(key) = cursor.filter(|value| !value.is_null()) {
        let (index, hash) =
            id(key)?.split_once('-').ok_or(Failure::CursorExpired)?;
        index
            .parse::<usize>()
            .ok()
            .filter(|&i| {
                i > 0 && i < rows.len() && i % LIMIT == 0 && hash == boundary(i)
            })
            .ok_or(Failure::CursorExpired)?
    } else {
        0
    };
    let end = (start + LIMIT).min(rows.len());
    let next = (end < rows.len()).then(|| format!("{}-{}", end, boundary(end)));
    Ok(json!({"items":rows[start..end],"nextCursor":next}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gateway::routing_tests::local_gateway, ipc::PaIpc};
    use flowy_account::{AuthClient, Config, Session};
    use std::{io::Write, net::TcpListener};

    fn key() -> String {
        uuid::Uuid::now_v7().to_string()
    }
    fn request(epoch: &Value, body: Value) -> Value {
        json!({"v":1,"epoch":epoch,"body":body,"requestId":key()})
    }
    fn input(text: &str) -> Value {
        json!({"inputId":key(),"taskId":null,"expectedRevision":null,"kind":"message","text":text,"uploadIds":[],"waitId":null})
    }
    fn data(reply: Value) -> Value {
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(reply.get("error").is_none());
        reply["data"].clone()
    }
    fn emit(case: &str, command: &str, reply: &Value) {
        println!("\npa_workspace_case={}", record(case, command, reply));
    }
    // The shared workspace suite has a closed list of case IDs. Additional
    // scenarios carry the same envelope but are checked independently.
    fn emit_scenario(case: &str, command: &str, reply: &Value) {
        println!("\npa_scenario_case={}", record(case, command, reply));
    }
    fn record(case: &str, command: &str, reply: &Value) -> String {
        let line = json!({"caseId":case,"command":command,"response":reply})
            .to_string();
        for secret in [
            "test-auth-key",
            "private-key",
            "http:",
            "accessToken",
            "local-workspace",
            "staged",
            "feedback",
            "C:\\",
        ] {
            assert!(!line.contains(secret))
        }
        line
    }
    mod actions;
    mod answers;
    mod brief;
    mod calendar;
    mod capacity;
    mod catalog;
    mod locations;
    mod sources;
    mod usage;

    fn account_request(
        account: &TcpListener,
    ) -> tokio::task::JoinHandle<std::net::TcpStream> {
        let server = account.try_clone().unwrap();
        tokio::task::spawn_blocking(move || {
            server.set_nonblocking(true).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(6);
            let socket = loop {
                match server.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    _ => panic!("missing local request"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            flowy_http::test_support::drain_request(&socket).unwrap();
            socket
        })
    }
    fn reply_account(mut socket: std::net::TcpStream, body: Value) {
        let payload = body.to_string();
        write!(socket,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",payload.len(),payload).unwrap();
    }
    async fn confirm(pa: &PaIpc, account: &TcpListener) -> Value {
        let socket = account_request(account);
        let service = tokio::spawn(async move {
            reply_account(
                socket.await.unwrap(),
                json!({"code":200,"data":{"id":1,"nickname":"Synthetic"}}),
            );
        });
        let state = data(
            pa.pa_session_get(request(&Value::Null, json!({})))
                .await
                .unwrap(),
        );
        service.await.unwrap();
        assert_eq!(state["state"], "signedIn");
        state["epoch"].clone()
    }

    async fn snapshot(
        pa: &PaIpc,
        epoch: &Value,
        condition: impl Fn(&Value) -> bool,
    ) -> Value {
        snapshot_within(pa, epoch, Duration::from_secs(15), condition).await
    }

    async fn snapshot_within(
        pa: &PaIpc,
        epoch: &Value,
        budget: Duration,
        condition: impl Fn(&Value) -> bool,
    ) -> Value {
        let limit = tokio::time::Instant::now() + budget;
        loop {
            let reply =
                pa.pa_snapshot_get(request(epoch, json!({}))).await.unwrap();
            if condition(&reply["data"]) {
                return reply;
            }
            assert!(
                tokio::time::Instant::now() < limit,
                "missing workspace facts {reply}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    fn task<'a>(view: &'a Value, source: &Value) -> &'a Value {
        view["tasks"]
            .as_array()
            .and_then(|rows| rows.iter().find(|t| t["sourceId"] == *source))
            .unwrap_or(&Value::Null)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn authorised_commands_follow_the_real_workspace_after_lost_events() {
        let (root, _loopback, gateway, _) = local_gateway();
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = Config {
            base_url: format!("http://{}", account.local_addr().unwrap()),
            channel: String::new(),
            app: String::new(),
            invite_code: String::new(),
        };
        let history = root.path().join("history");
        let mut pa =
            PaIpc::with_auth(history.clone(), AuthClient::new(config.clone()));
        let gate = Arc::get_mut(&mut pa.gate).unwrap();
        gate.store
            .save(&Session {
                access_token: "test-auth-key".into(),
                email: "test@example.test".into(),
                user_id: Some(1),
                display_name: "Synthetic".into(),
            })
            .unwrap();
        gate.workspace.catalog = |_, _| {
            flowy_account::parse_available_models(&json!({
                "cloud":[{"id":"AIPC-qwen3.8-flash","minTierLevel":0,"endpoint":format!("{}/v1",flowy_account::DEFAULT_BASE_URL)}],
                "effectiveModelTier":1
            }))
        };
        let epoch = confirm(&pa, &account).await;
        let mut events = pa.subscribe();
        let hold = Arc::new(tokio::sync::Notify::new());
        let original_upload = key();
        let (model, stream) = crate::fixture::controlled(
            Some(hold.clone()),
            Some(original_upload.clone()),
        );
        let harness =
            Harness::open(&history, OWNER, model.clone(), stream.clone())
                .unwrap();
        let (dispatch, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        harness
            .register_work_resolver(Arc::new(move |_, revision, _| {
                if revision == 2 {
                    tokio::task::block_in_place(|| {
                        wait.lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(6))
                    })
                    .map_err(|_| {
                        "controlled dispatch was not released".to_owned()
                    })?;
                }
                Ok((model.clone(), stream.clone()))
            }))
            .unwrap();
        gateway.attach_attempts(&harness).unwrap();
        assert!(
            pa.gate
                .install(epoch.as_str().unwrap(), || Running::bind(
                    gateway.clone(),
                    harness
                ))
                .is_ok()
        );

        let first = root.path().join("same.txt");
        let second = history.join("same.txt");
        flowy_platform::fs::write(&first, b"first").unwrap();
        flowy_platform::fs::write(&second, vec![b'b'; 16 * 1024 * 1024])
            .unwrap();
        let originals = [first.clone(), second.clone()];
        let measure = || {
            originals.each_ref().map(|path| {
                let bytes = flowy_platform::fs::read(path).unwrap();
                (bytes.len(), format!("{:x}", Sha256::digest(&bytes)))
            })
        };
        let initial = measure();
        let pick = pa
            .pa_upload_select(
                request(&epoch, json!({"source":"picker"})),
                move |_| Ok(vec![first, second]),
            )
            .await
            .unwrap();
        emit("F1", "pa_upload_select", &pick);
        let picks = &data(pick)["selections"];
        assert_ne!(picks[0]["selectionId"], picks[1]["selectionId"]);
        let ids = [original_upload, key()];
        let accept = |i: usize| {
            pa.pa_upload_accept(request(&epoch,json!({"uploadId":ids[i],"selectionId":picks[i]["selectionId"]})))
        };
        let accepted = accept(0).await.unwrap();
        emit("F2", "pa_upload_accept", &accepted);
        assert_eq!(data(accepted)["state"], "accepted");
        let read = |i: usize| {
            pa.pa_upload_get(request(&epoch, json!({"uploadId":ids[i]})))
        };
        let status = read(0).await.unwrap();
        emit("F3", "pa_upload_get", &status);
        assert_eq!(data(status)["parseState"], "parsed");
        let cancel = async {
            let initial = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let status = read(1).await.unwrap();
                    if status["ok"] == true {
                        break data(status);
                    }
                    assert_eq!(status["error"]["code"], "NOT_FOUND");
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let reply = pa
                .pa_upload_cancel(request(&epoch, json!({"uploadId":ids[1]})))
                .await
                .unwrap();
            emit(
                if initial["state"] == "receiving" {
                    "F4"
                } else {
                    "F4-DRAFT"
                },
                "pa_upload_cancel",
                &reply,
            );
            assert_eq!(data(reply)["state"], "cancelled");
        };
        let (result, ()) = tokio::join!(accept(1), cancel);
        let state = data(result.unwrap());
        assert!(matches!(
            state["state"].as_str(),
            Some("cancelled" | "accepted")
        ));
        assert_eq!(data(read(1).await.unwrap())["state"], "cancelled");
        assert_eq!(data(accept(1).await.unwrap())["state"], "cancelled");
        let mut a = input("SQLite A");
        a["uploadIds"] = json!([ids[0]]);
        let accepted = pa
            .pa_input_submit(request(&epoch, a.clone()))
            .await
            .unwrap();
        emit("F5", "pa_input_submit", &accepted);
        let a_id = data(accepted)["messageId"].clone();
        let files = pa
            .pa_library_get(request(
                &epoch,
                json!({"cursor":null,"query":"same"}),
            ))
            .await
            .unwrap();
        emit("F7", "pa_library_get", &files);
        assert_eq!(data(files)["items"].as_array().unwrap().len(), 1);
        let read = pa
            .pa_upload_open(request(
                &epoch,
                json!({"messageId":a_id,"uploadId":ids[0]}),
            ))
            .await
            .unwrap();
        emit("F8", "pa_upload_open", &read);
        assert_eq!(data(read)["text"], "first");
        let messages = pa
            .pa_messages_get(request(
                &epoch,
                json!({"taskId":null,"cursor":null}),
            ))
            .await
            .unwrap();
        emit("F6", "pa_messages_get", &messages);
        assert!(
            data(messages)["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["uploadIds"] == a["uploadIds"])
        );
        let sent = input("SQLite B");
        let b_id = data(
            pa.pa_input_submit(request(&epoch, sent.clone()))
                .await
                .unwrap(),
        )["messageId"]
            .clone();
        let start = snapshot(&pa, &epoch, |v| {
            !task(v, &a_id)["latest"].is_null()
                && !task(v, &b_id)["latest"].is_null()
        })
        .await;
        let before = &start["data"];
        let (left, right) = (task(before, &a_id), task(before, &b_id));
        assert_eq!(left["title"], right["title"]);
        assert_ne!(left["taskId"], right["taskId"]);
        let event = tokio::time::timeout(Duration::from_secs(4), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event["kind"], "workspace");
        assert_eq!(event["epoch"], epoch);
        assert!(event["seq"].as_str().unwrap().parse::<u64>().unwrap() > 0);
        drop(events);

        let mut b = input("受控改稿");
        b["taskId"] = right["taskId"].clone();
        b["expectedRevision"] = right["revision"].clone();
        let submit = pa
            .pa_input_submit(request(&epoch, b.clone()))
            .await
            .unwrap();
        emit("B1", "pa_input_submit", &submit);
        assert_eq!(submit["data"]["links"][0]["revision"], "2");
        assert_eq!(submit["data"]["links"][0]["received"], "1");
        let original = submit["data"]["messageId"].clone();
        drop(submit);
        let get = || request(&epoch, json!({"inputId":b["inputId"]}));
        let receipt = pa.pa_input_get(get()).await.unwrap();
        assert_eq!(receipt["data"]["messageId"], original);
        assert_eq!(receipt["data"]["links"][0]["received"], "1");
        emit("B2", "pa_input_get", &receipt);
        dispatch.send(()).unwrap();
        let mut changed = b.clone();
        changed["taskId"] = left["taskId"].clone();
        assert_eq!(changed["expectedRevision"], left["revision"]);
        let changed_target = pa
            .pa_input_submit(request(&epoch, changed.clone()))
            .await
            .unwrap();
        assert_eq!(changed_target["error"]["code"], "INPUT_CONFLICT");
        assert_eq!(changed_target["error"]["intake"], "accepted");
        emit("B3", "pa_input_submit", &changed_target);
        changed["expectedRevision"] = json!("99");
        let conflict =
            pa.pa_input_submit(request(&epoch, changed)).await.unwrap();
        assert_eq!(conflict["error"]["code"], "INPUT_CONFLICT");
        assert_eq!(conflict["error"]["intake"], "accepted");
        emit("B3-STALE", "pa_input_submit", &conflict);
        let replay = data(
            pa.pa_input_submit(request(&epoch, b.clone()))
                .await
                .unwrap(),
        );
        assert_eq!(replay["messageId"], original);
        let mut stale = b.clone();
        stale["inputId"] = json!(key());
        let denied = pa.pa_input_submit(request(&epoch, stale)).await.unwrap();
        assert_eq!(denied["error"]["code"], "STALE_REVISION");
        assert_eq!(denied["error"]["revision"], "2");
        emit("B5", "pa_input_submit", &denied);
        let progress =
            snapshot(&pa, &epoch, |v| task(v, &b_id)["received"] == "2").await;
        let task_b = task(&progress["data"], &b_id);
        assert!(task_b["latest"].is_null());
        assert_eq!(task(&progress["data"], &a_id)["latest"], left["latest"]);
        emit("D1", "pa_snapshot_get", &progress);
        let second = pa.pa_input_get(get()).await.unwrap();
        assert_eq!(second["data"]["links"][0]["received"], "2");
        emit("B4", "pa_input_get", &second);
        let before_close = &progress["data"]["seq"];
        let stable = pa
            .pa_snapshot_get(request(&epoch, json!({})))
            .await
            .unwrap();
        assert_eq!(stable["data"]["seq"], *before_close);
        pa.window_closed();
        assert!(!gateway.is_revoked());
        hold.notify_one();
        let next = confirm(&pa, &account).await;
        assert_ne!(next, epoch);
        let stale = pa.pa_input_get(get()).await.unwrap();
        assert_eq!(stale["error"]["code"], "STALE_EPOCH");
        let after = snapshot(&pa, &next, |v| {
            task(v, &b_id)["latest"]["revision"] == "2"
        })
        .await;
        emit("D2", "pa_snapshot_get", &after);
        let latest = &task(&after["data"], &b_id)["latest"];
        assert_eq!(latest["parentId"], original);
        assert_ne!(latest["assetId"], right["latest"]["assetId"]);
        // Replay the real, post-reopen envelopes independently of the closed
        // D1-D5 list. The two tasks share a title, never an asset or upload.
        for (case, target, parent, uploads) in [
            ("BG042-main", Value::Null, &b_id, json!([])),
            (
                "BG042-a",
                left["taskId"].clone(),
                &a_id,
                a["uploadIds"].clone(),
            ),
            ("BG042-b", right["taskId"].clone(), &b_id, json!([])),
        ] {
            let page = pa
                .pa_messages_get(request(
                    &next,
                    json!({"taskId":target,"cursor":null}),
                ))
                .await
                .unwrap();
            let rows = page["data"]["items"].as_array().unwrap();
            assert!(rows.iter().all(|row| row["taskId"] == target));
            if !target.is_null() {
                let relay = rows
                    .iter()
                    .find(|row| {
                        row["origin"] == "forward"
                            && &row["messageId"] == parent
                    })
                    .expect("forwarded brief");
                assert_eq!(relay["uploadIds"], uploads);
                assert_eq!(relay["assets"], json!([]));
            }
            let outputs = rows
                .iter()
                .filter(|row| !row["assets"].as_array().unwrap().is_empty())
                .collect::<Vec<_>>();
            let expected = if target.is_null() {
                vec![&left["latest"], &right["latest"]]
            } else if target == right["taskId"] {
                vec![latest]
            } else {
                vec![]
            };
            assert_eq!(outputs.len(), expected.len());
            for asset in expected {
                assert!(
                    outputs.iter().any(|row| row["origin"] == "report"
                        && row["replyTo"] == asset["parentId"]
                        && row["assets"] == json!([asset])),
                    "missing {case} report"
                );
            }
            println!(
                "\npa_asset_scope={}",
                record(case, "pa_messages_get", &page)
            );
        }
        for (case, asset, text) in [
            ("D3", latest, "# 修改后的 SQLite 正文"),
            ("D4", &right["latest"], "# SQLite 正文"),
        ] {
            let read=pa.pa_asset_open(request(&next,json!({"parentId":asset["parentId"],"assetId":asset["assetId"]}))).await.unwrap();
            emit(case, "pa_asset_open", &read);
            assert_eq!(data(read)["text"], text);
        }
        let bad = pa
            .pa_asset_open(request(
                &next,
                json!({"parentId":a_id,"assetId":latest["assetId"]}),
            ))
            .await
            .unwrap();
        assert_eq!(bad["error"]["code"], "NOT_FOUND");
        emit("D5-OTHER", "pa_asset_open", &bad);
        let old_parent = pa
            .pa_asset_open(request(
                &next,
                json!({"parentId":b_id,"assetId":latest["assetId"]}),
            ))
            .await
            .unwrap();
        assert_eq!(old_parent["error"]["code"], "NOT_FOUND");
        emit("D5", "pa_asset_open", &old_parent);
        let wait = input("受控询问");
        let waiting =
            data(pa.pa_input_submit(request(&next, wait)).await.unwrap());
        let marked = snapshot(&pa, &next, |v| {
            task(v, &waiting["messageId"])["state"] == "waiting"
        })
        .await;
        let waiting_task = task(&marked["data"], &waiting["messageId"]);
        let mut old = input("更新");
        old["taskId"] = waiting_task["taskId"].clone();
        old["expectedRevision"] = waiting_task["revision"].clone();
        old["waitId"] = json!("old-question");
        let reject = pa
            .pa_input_submit(request(&next, old.clone()))
            .await
            .unwrap();
        emit("H2", "pa_input_submit", &reject);
        assert_eq!(reject["error"]["code"], "STALE_WAIT");
        let mut stop = input("");
        stop["taskId"] = left["taskId"].clone();
        stop["kind"] = json!("stop");
        stop["expectedRevision"] = json!("1");
        let finished_stop =
            pa.pa_input_submit(request(&next, stop)).await.unwrap();
        assert_eq!(finished_stop["error"]["code"], "UNSUPPORTED");
        let signed_out = pa.pa_logout(request(&next, json!({}))).await.unwrap();
        assert_eq!(data(signed_out)["state"], "signedOut");
        assert!(gateway.is_revoked());
        let mut restored =
            PaIpc::with_auth(history.clone(), AuthClient::new(config));
        Arc::get_mut(&mut restored.gate).unwrap().workspace.catalog =
            pa.gate.workspace.catalog;
        restored
            .gate
            .store
            .save(&Session {
                access_token: "test-auth-key".into(),
                email: "test@example.test".into(),
                user_id: Some(1),
                display_name: "Synthetic".into(),
            })
            .unwrap();
        let current = confirm(&restored, &account).await;
        let closed = snapshot(&restored, &current, |v| {
            task(v, &waiting["messageId"])["state"] == "waiting"
        })
        .await;
        assert_eq!(
            task(&closed["data"], &waiting["messageId"])["waiting"],
            waiting_task["waiting"]
        );
        emit("H1", "pa_snapshot_get", &closed);
        let read = restored
            .pa_upload_open(request(
                &current,
                json!({"messageId":a_id,"uploadId":ids[0]}),
            ))
            .await
            .unwrap();
        assert_eq!(data(read)["text"], "first");
        let cancel = restored
            .pa_upload_cancel(request(&current, json!({"uploadId":ids[0]})))
            .await
            .unwrap();
        assert_eq!(cancel["error"]["code"], "FORBIDDEN");
        let prior = data(
            restored
                .pa_input_submit(request(&current, a.clone()))
                .await
                .unwrap(),
        );
        assert_eq!(prior["messageId"], a_id);
        let mut changed = a.clone();
        changed["uploadIds"] = json!([ids[1]]);
        let conflict = restored
            .pa_input_submit(request(&current, changed))
            .await
            .unwrap();
        assert_eq!(conflict["error"]["code"], "INPUT_CONFLICT");
        assert_eq!(conflict["error"]["intake"], "accepted");
        let task_messages = data(
            restored
                .pa_messages_get(request(
                    &current,
                    json!({"taskId":b["taskId"],"cursor":null}),
                ))
                .await
                .unwrap(),
        );
        assert!(
            task_messages["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["messageId"] == original
                    && item["origin"] == "user")
        );
        let again = data(
            restored
                .pa_input_get(request(
                    &current,
                    json!({"inputId":b["inputId"]}),
                ))
                .await
                .unwrap(),
        );
        assert_eq!(again["messageId"], original);
        let (_account_root, _local_endpoint, active, _) = local_gateway();
        let (model, stream) = crate::fixture::sample();
        let harness = Harness::open(&history, OWNER, model, stream).unwrap();
        assert!(
            restored
                .gate
                .install(current.as_str().unwrap(), || Running::bind(
                    active, harness
                ))
                .is_ok()
        );
        let reject = restored
            .pa_input_submit(request(&current, old))
            .await
            .unwrap();
        assert_eq!(reject["error"]["code"], "STALE_WAIT");
        emit("H2-REOPEN", "pa_input_submit", &reject);
        let final_files = measure();
        println!(
            "originals={}",
            json!({"before":initial,"after":final_files})
        );
        assert_eq!(initial, final_files);
    }

    #[tokio::test]
    async fn local_restrictions_never_wait_for_a_model_grant() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static LOOKUPS: AtomicUsize = AtomicUsize::new(0);
        let (root, _loopback, gateway, _) = local_gateway();
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = Config {
            base_url: format!("http://{}", account.local_addr().unwrap()),
            channel: String::new(),
            app: String::new(),
            invite_code: String::new(),
        };
        let history = root.path().join("offline-history");
        let mut pa = PaIpc::with_auth(history.clone(), AuthClient::new(config));
        let gate = Arc::get_mut(&mut pa.gate).unwrap();
        gate.store
            .save(&Session {
                access_token: "test-auth-key".into(),
                email: "test@example.test".into(),
                user_id: Some(1),
                display_name: "Synthetic".into(),
            })
            .unwrap();
        gate.workspace.catalog = |_, _| {
            LOOKUPS.fetch_add(1, Ordering::SeqCst);
            Err(flowy_account::AuthError::Transport)
        };
        let epoch = confirm(&pa, &account).await;
        let hold = Arc::new(tokio::sync::Notify::new());
        let (model, stream) =
            crate::fixture::controlled(Some(hold.clone()), None);
        let harness = Harness::open(&history, OWNER, model, stream).unwrap();
        let source = json!(harness.submit("受控改稿").unwrap());
        assert!(
            pa.gate
                .install(epoch.as_str().unwrap(), || Running::bind(
                    gateway, harness
                ))
                .is_ok()
        );
        let active =
            snapshot(&pa, &epoch, |v| task(v, &source)["state"] == "running")
                .await;
        let running = task(&active["data"], &source);
        let control = |kind: &str, wait: Option<&str>| {
            request(
                &epoch,
                json!({"inputId":key(),"kind":kind,"text":"","uploadIds":[],"waitId":wait,"taskId":running["taskId"],"expectedRevision":running["revision"]}),
            )
        };
        let pause = pa.pa_input_submit(control("pause", None)).await.unwrap();
        println!(
            "\nlocal pause={} lookups={}",
            pause["ok"],
            LOOKUPS.load(Ordering::SeqCst)
        );
        assert_eq!(LOOKUPS.load(Ordering::SeqCst), 0);
        assert_eq!(data(pause)["intake"], "accepted");
        let paused = data(
            pa.pa_snapshot_get(request(&epoch, json!({})))
                .await
                .unwrap(),
        );
        assert_eq!(task(&paused, &source)["state"], "paused");
        let no_wait = pa
            .pa_input_submit(control("decline", Some("unknown")))
            .await
            .unwrap();
        assert_eq!(no_wait["error"]["code"], "STALE_WAIT");
        let stop = pa.pa_input_submit(control("stop", None)).await.unwrap();
        assert_eq!(data(stop)["intake"], "accepted");
        assert_eq!(LOOKUPS.load(Ordering::SeqCst), 0);
        for action in
            [control("resume", None), control("approve", Some("unknown"))]
        {
            let denied = pa.pa_input_submit(action).await.unwrap();
            assert_eq!(denied["error"]["code"], "UNAVAILABLE");
        }
        assert_eq!(LOOKUPS.load(Ordering::SeqCst), 2);
        hold.notify_one();
        let stopped = data(
            pa.pa_snapshot_get(request(&epoch, json!({})))
                .await
                .unwrap(),
        );
        assert_eq!(task(&stopped, &source)["state"], "stopped");
    }
}
