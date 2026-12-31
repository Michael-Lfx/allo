//! Trusted bindings installed by the client for this workspace lifetime only.
use super::{Harness, Outcome};
use super::{Inner, InputError, Task, Waiting, concierge::param};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    serde::Serialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Depth {
    Quick,
    #[default]
    Standard,
    Deep,
}

pub type WorkResolver = Arc<
    dyn Fn(&str, u64, Depth) -> Outcome<(rpi_ai::Model, rpi_agent::StreamFn)>
        + Send
        + Sync,
>;

/// Read-only snapshot of exact enabled work model IDs currently available in
/// memory for this account binding. Never performs I/O or acquires the store lock.
pub type WorkModelCatalog = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Resolves one work revision's model and bound stream. When `exact_model` is
/// `Some(id)`, the resolver must pin strictly to that exact enabled model ID
/// without falling back to defaults.
pub type ExactWorkResolver = Arc<
    dyn Fn(
            &str,
            u64,
            Depth,
            Option<&str>,
        ) -> Outcome<(rpi_ai::Model, rpi_agent::StreamFn)>
        + Send
        + Sync,
>;

/// Combined work routing registration bound once per workspace lifetime.
#[derive(Clone)]
pub struct WorkRouting {
    pub catalog: WorkModelCatalog,
    pub resolve: ExactWorkResolver,
}

pub(crate) fn valid_exact_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.trim() == id
        && !id.eq_ignore_ascii_case("auto")
        && !id.eq_ignore_ascii_case("aipc-auto")
        && !id.eq_ignore_ascii_case("default")
        && !id.eq_ignore_ascii_case("local")
        && !id.eq_ignore_ascii_case("flowy-workspace")
        && id.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
        })
        && id.bytes().any(|b| b.is_ascii_alphabetic())
}

impl Inner {
    /// Read the currently enabled exact model IDs from memory. Callers must
    /// never hold the SQLite store lock while invoking this callback.
    pub(crate) fn available_work_models(&self) -> Vec<String> {
        let Some(routing) = self.resolve_work.get() else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        for id in (routing.catalog)() {
            if valid_exact_model_id(&id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    pub(crate) fn resolve_work_route(
        &self,
        task: &Task,
        revision: u64,
        depth: Depth,
    ) -> Outcome<(rpi_ai::Model, rpi_agent::StreamFn)> {
        let exact = task.exact_model();
        if let Some(id) = exact
            && !valid_exact_model_id(id)
        {
            return Err("invalid saved exact model id".into());
        }
        if let Some(routing) = self.resolve_work.get() {
            (routing.resolve)(&task.id, revision, depth, exact)
        } else if exact.is_some() {
            Err("explicit model selection requires a work resolver".into())
        } else if task.is_application() {
            Err("application work unavailable".into())
        } else {
            Ok((self.model.clone(), self.stream.clone()))
        }
    }
}

/// One authorized parameterized web operation (`WebSearch` query or `WebFetch`
/// URL). The client checks current authorization, input scope, and cancellation
/// before sending and again before returning evidence.
pub type WebOperation = Arc<
    dyn Fn(String, CancellationToken) -> BoxFuture<'static, Outcome<String>>
        + Send
        + Sync,
>;

/// Parameterized web capabilities installed for one authorized input or work
/// revision. Absent fields omit the corresponding tool from the model context.
#[derive(Clone, Default)]
pub struct WebCapabilities {
    pub search: Option<WebOperation>,
    pub fetch: Option<WebOperation>,
}

impl WebCapabilities {
    pub fn is_empty(&self) -> bool {
        self.search.is_none() && self.fetch.is_none()
    }
}

pub type WebResolver = Arc<
    dyn Fn(&str, Option<(&str, u64)>) -> Option<WebCapabilities> + Send + Sync,
>;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Operation {
    pub task_id: String,
    pub revision: u64,
    pub wait_id: String,
    pub target: String,
    pub content: String,
    pub fee: String,
}

pub type ActionExecutor = Arc<dyn Fn(&Operation) -> Outcome<()> + Send + Sync>;

/// The client must validate scope and budget again at execution, use wait_id
/// as the operation key, and never replay an uncertain result.
pub struct ApprovedAction {
    pub name: String,
    pub scope: String,
    pub authorize: Arc<dyn Fn(&Operation) -> bool + Send + Sync>,
    pub execute: ActionExecutor,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Pending {
    name: String,
    scope: String,
    request: Operation,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending").finish_non_exhaustive()
    }
}

impl Pending {
    fn matches(&self, task: &Task, grant: &ApprovedAction) -> bool {
        self.scope == grant.scope
            && self.name == grant.name
            && self.request.task_id == task.id
            && self.request.revision == task.revision
    }

    /// Read-only authorization probe for an existing pending approval wait.
    /// Callers must release the store lock first and never execute here.
    pub(crate) fn authorization_active(
        &self,
        host: &Inner,
        task: &Task,
        wait_id: &str,
    ) -> bool {
        !host.cancel.is_cancelled()
            && self.request.wait_id == wait_id
            && host.action.get().is_some_and(|grant| {
                self.matches(task, grant) && (grant.authorize)(&self.request)
            })
    }

    pub(super) fn approve(
        &self,
        host: &Inner,
        task: &Task,
        id: &str,
    ) -> Result<(), InputError> {
        let grant = host.action.get().ok_or(InputError::Unavailable)?;
        if self.request.wait_id != id
            || !self.matches(task, grant)
            || !(grant.authorize)(&self.request)
        {
            return Err(InputError::Unavailable);
        }
        Ok(())
    }
}

pub(super) fn propose(
    host: &Inner,
    key: &str,
    rev: u64,
    args: &serde_json::Value,
) -> Outcome<String> {
    let grant = host.action.get().ok_or("unknown action")?;
    let data = &args["json_args"];
    if param(args, "action_name")? != grant.name
        || data.as_object().is_none_or(|o| o.len() != 3)
        || args.as_object().is_none_or(|o| o.len() != 2)
    {
        return Err("invalid action".into());
    }
    let request = Operation {
        task_id: key.to_owned(),
        revision: rev,
        wait_id: super::id(),
        target: param(data, "target")?.into(),
        content: param(data, "content")?.into(),
        fee: param(data, "fee")?.into(),
    };
    if request.target.len() > 512
        || request.content.len() > 4096
        || request.fee.len() > 128
        || !(grant.authorize)(&request)
    {
        return Err("action unavailable".into());
    }
    let db = host.store()?;
    let mut task = db.task(key)?;
    let token = db.active.get(key).ok_or("no active task")?;
    if task.status != "running"
        || task.received != rev
        || task.revision != rev
        || !task.staged.is_empty()
        || token.is_cancelled()
    {
        return Err("inactive action".into());
    }
    let prompt = format!(
        "{}\n目标 {}\n内容 {}\n费用 {}",
        grant.name, data["target"], data["content"], data["fee"]
    );
    task.waiting = Some(Waiting {
        wait_id: request.wait_id.clone(),
        kind: "approval".into(),
        prompt,
    });
    task.private_action = Some(Pending {
        name: grant.name.clone(),
        scope: grant.scope.clone(),
        request,
    });
    task.status = "waiting".into();
    db.save(&task)?;
    token.cancel();
    super::concierge::notify_wait(host, &task);
    Ok(serde_json::json!({"status":"waiting"}).to_string())
}

pub(super) fn execute(
    host: &Inner,
    task: &Task,
    token: &CancellationToken,
) -> Outcome<()> {
    let pending = task.private_action.as_ref().ok_or("missing action")?;
    let grant = host.action.get().ok_or("action unavailable")?;
    if !pending.matches(task, grant) || !(grant.authorize)(&pending.request) {
        return Err("action unavailable".into());
    }
    let db = host.store()?;
    let mut current = db.task(&task.id)?;
    if current.revision != task.revision
        || current.status != "queued"
        || current.private_action != task.private_action
        || current.waiting.is_some()
        || token.is_cancelled()
    {
        return Ok(());
    }
    // Reserve the operation before crossing the effect boundary. A crash
    // here has the same recovery rule as a missing reply: never send again.
    current.status = "unknown".into();
    current.received = current.revision;
    db.save(&current)?;
    drop(db);
    let allowed = !token.is_cancelled() && (grant.authorize)(&pending.request);
    // Authorization can block while the workspace closes. Only a skipped
    // executor proves that the reserved operation had no effect.
    let result = (allowed && !token.is_cancelled())
        .then(|| (grant.execute)(&pending.request));
    let db = host.store()?;
    let mut current = db.task(&task.id)?;
    if current.status == "unknown"
        && current.revision == task.revision
        && current.private_action == task.private_action
    {
        match result {
            None => current.status = "interrupted".into(),
            Some(Ok(())) if !token.is_cancelled() => {
                current.status = "done".into();
                current.private_action = None;
            }
            _ => return Ok(()),
        }
        db.save(&current)?;
    }
    Ok(())
}

impl Harness {
    pub fn register_work_routing(&self, routing: WorkRouting) -> Outcome<()> {
        self.inner
            .resolve_work
            .set(routing)
            .map_err(|_| "work resolver already installed".into())
    }

    pub fn register_work_resolver(&self, resolve: WorkResolver) -> Outcome<()> {
        self.register_work_routing(WorkRouting {
            catalog: Arc::new(Vec::new),
            resolve: Arc::new(move |task, revision, depth, exact_model| {
                if exact_model.is_some() {
                    return Err("explicit model selection unavailable".into());
                }
                resolve(task, revision, depth)
            }),
        })
    }

    pub fn register_web(&self, resolve: WebResolver) -> Outcome<()> {
        self.inner
            .web
            .set(resolve)
            .map_err(|_| "web resolver already installed".into())
    }

    pub fn register_action(&self, grant: ApprovedAction) -> Outcome<()> {
        if grant.name.trim().is_empty()
            || grant.name.starts_with("core:")
            || grant.scope.trim().is_empty()
        {
            return Err("invalid action binding".into());
        }
        self.inner
            .action
            .set(grant)
            .map_err(|_| "action already installed".into())
    }
}
