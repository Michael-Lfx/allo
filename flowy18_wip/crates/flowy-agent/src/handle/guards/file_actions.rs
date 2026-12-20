//! Host-owned admission for recoverable moves and opt-in file send providers.
//! A provider marked `external_send` accepts exactly `{path,destination}`.
//! No network implementation is registered here.
use super::provider_staging::canonical_tool_args_hash;
use super::scope_confirm_gate::{
    probe_scope_confirm_target, verify_scope_confirm_targets_unchanged,
};
use crate::handle::{HostState, lock};
use flowy_agent_core::tools::ToolDefinition;
use flowy_agent_core::{
    ScopeConfirmTargetRecord, ToolCallArgs, ToolExecutionResult, ToolRegistry,
    ToolSource,
};
use flowy_core::{fs, persistence::atomic_write_durable};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak, atomic::Ordering},
};

pub(in crate::handle) const TRASH: &str = "move_to_trash";
const SEND: &str = "external_send";

pub(super) fn is_send(def: &ToolDefinition) -> bool {
    matches!(def.source(), ToolSource::Provider(_))
        && def.tags().iter().any(|tag| tag == SEND)
}

pub(super) struct Action {
    pub snapshot: ScopeConfirmTargetRecord,
    pub destination: Option<String>,
    pub summary: String,
}

impl Action {
    pub fn parse(cwd: &Path, args: &Value, send: bool) -> Result<Self, String> {
        let error = || {
            "INVALID_FILE_ACTION: expected a regular workspace file and a verified destination for send".to_owned()
        };
        let obj = args.as_object().ok_or_else(error)?;
        if obj.len() != 1 + usize::from(send) {
            return Err(error());
        }
        let path = args["path"].as_str().ok_or_else(error)?;
        let snapshot = probe_scope_confirm_target(cwd, path)?;
        if !snapshot.exists_on_disk
            || snapshot.expected_sha256.is_none()
            || snapshot.relative_path != path
            || path.chars().any(char::is_control)
            || path.split('/').any(|s| s.starts_with('.'))
        {
            return Err(error());
        }
        let destination = if send {
            let raw = args["destination"].as_str().ok_or_else(error)?;
            let url = url::Url::parse(raw).map_err(|_| error())?;
            if url.scheme() != "https"
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
                || url.query().is_some()
                || raw != raw.trim()
                || raw.chars().any(char::is_control)
            {
                return Err(error());
            }
            Some(raw.to_owned())
        } else {
            None
        };
        let summary = destination
            .as_ref()
            .map_or_else(|| path.to_owned(), |url| format!("{path} → {url}"));
        Ok(Self {
            snapshot,
            destination,
            summary,
        })
    }

    pub fn bound_args(&self, args: &Value) -> Value {
        json!({"arguments":args,"sha256":self.snapshot.expected_sha256})
    }
}

struct Ticket {
    hash: String,
    snapshot: ScopeConfirmTargetRecord,
    epoch: u64,
    service: u64,
    root: String,
}

#[derive(Clone, Default)]
pub(super) struct Gate(Arc<Mutex<HashMap<String, Ticket>>>);

fn unique_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

pub(in crate::handle) fn trash_hash(
    cwd: &Path,
    args: &Value,
) -> Option<String> {
    let action = Action::parse(cwd, args, false).ok()?;
    Some(canonical_tool_args_hash(TRASH, &action.bound_args(args)))
}

fn recycle(
    cwd: &Path,
    snapshot: &ScopeConfirmTargetRecord,
) -> Result<Value, String> {
    let path = &snapshot.relative_path;
    let base = cwd.join(".flowy").join("trash");
    for dir in [cwd.join(".flowy"), base.clone()] {
        if !fs::exists(&dir).map_err(|e| e.to_string())? {
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
        }
        let meta = fs::symlink_metadata(&dir).map_err(|e| e.to_string())?;
        if !meta.is_dir()
            || meta.is_symlink()
            || fs::is_windows_reparse_point(&meta)
        {
            return Err("unsafe recovery folder".into());
        }
    }
    let id = unique_id()?;
    let slot = base.join(&id);
    fs::create_dir(&slot).map_err(|e| e.to_string())?;
    let receipt = json!({"original":path,"recovery":format!(".flowy/trash/{id}/payload"),"sha256":snapshot.expected_sha256});
    atomic_write_durable(
        &slot.join("receipt.json"),
        receipt.to_string().as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    verify_scope_confirm_targets_unchanged(
        cwd,
        std::slice::from_ref(snapshot),
    )?;
    fs::rename(cwd.join(path), slot.join("payload"))
        .map_err(|e| e.to_string())?;
    Ok(receipt)
}

impl Gate {
    pub fn arm(
        &self,
        id: &str,
        tool: &str,
        args: &Value,
        action: Action,
        root: &str,
        state: &HostState,
    ) {
        let ticket = Ticket {
            hash: canonical_tool_args_hash(tool, args),
            snapshot: action.snapshot,
            epoch: state.permission_epoch(root),
            service: state.service_epoch.load(Ordering::Acquire),
            root: root.to_owned(),
        };
        lock(&self.0).insert(id.to_owned(), ticket);
    }

    fn take(
        &self,
        args: &ToolCallArgs,
        cwd: &Path,
        state: &HostState,
    ) -> Option<Ticket> {
        let t = lock(&self.0).remove(&args.call_id)?;
        if t.hash != canonical_tool_args_hash(&args.name, &args.arguments)
            || t.service != state.service_epoch.load(Ordering::Acquire)
            || t.epoch != state.permission_epoch(&t.root)
            || verify_scope_confirm_targets_unchanged(
                cwd,
                std::slice::from_ref(&t.snapshot),
            )
            .is_err()
        {
            return None;
        }
        Some(t)
    }

    pub fn mount(
        &self,
        registry: &ToolRegistry,
        cwd: &Path,
        state: &Arc<HostState>,
        enable_trash: bool,
    ) {
        if enable_trash {
            registry.register(Arc::new(ToolDefinition::new(TRASH,
                "Move one regular file to recoverable project trash. Use only for requested recoverable deletion. Returns its recovery location.",
                json!({"type":"object","properties":{"path":{"type":"string","description":"Workspace-relative file path using forward slashes"}},"required":["path"],"additionalProperties":false}),
                |_,_| Box::pin(async { ToolExecutionResult::error("STALE_APPROVAL","Missing host admission") }))));
        }
        for def in registry.definitions() {
            let send = is_send(&def);
            if !(send || enable_trash && def.name == TRASH) {
                continue;
            }
            let mut wrapped = (*def).clone().with_read_only(false);
            wrapped.is_concurrency_safe = false;
            let gate = self.clone();
            let weak: Weak<HostState> = Arc::downgrade(state);
            let root = cwd.to_owned();
            wrapped.execute = Arc::new(move |args, ctx| {
                let (gate, weak, root, def) =
                    (gate.clone(), weak.clone(), root.clone(), def.clone());
                Box::pin(async move {
                    let denied = || {
                        ToolExecutionResult::error(
                            "STALE_APPROVAL",
                            "File action no longer authorized",
                        )
                    };
                    let Some(state) = weak.upgrade() else {
                        return denied();
                    };
                    let Some(ticket) = gate.take(&args, &root, &state) else {
                        return denied();
                    };
                    if ctx.signal.is_cancelled() {
                        return denied();
                    }
                    if !send {
                        return match recycle(&root, &ticket.snapshot) {
                            Ok(value) => {
                                ToolExecutionResult::success_value(value)
                            }
                            Err(reason) => ToolExecutionResult::error(
                                "RECYCLE_FAILED",
                                reason,
                            ),
                        };
                    }
                    let Ok(id) = unique_id() else { return denied() };
                    let audit = state.root.join("send-audit");
                    if fs::create_dir_all_private(&audit).is_err() {
                        return denied();
                    }
                    let path: PathBuf = audit.join(format!("{id}.json"));
                    let record = |status: &str| {
                        atomic_write_durable(&path,json!({
                        "status":status,"tool":def.name,"binding":ticket.hash,
                        "session":crate::delivery::hash_bytes(ticket.root.as_bytes()),
                        "source_sha256":ticket.snapshot.expected_sha256,
                    }).to_string().as_bytes())
                    };
                    if record("dispatched").is_err() {
                        return denied();
                    }
                    let result = (def.execute)(args, ctx).await;
                    let status = if matches!(
                        result,
                        ToolExecutionResult::Success { .. }
                    ) {
                        "completed"
                    } else {
                        "failed"
                    };
                    if record(status).is_err() {
                        tracing::warn!("send audit completion unavailable");
                    }
                    result
                })
            });
            registry.register(Arc::new(wrapped));
        }
    }
}
