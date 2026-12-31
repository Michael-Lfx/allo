//! Bind application reads to the exact Work revision alongside its file
//! and approval tools. A delegated task inherits no application writes.
use crate::{Applications, Inner, Task, work::current_work};
use rpi_agent::{
    AgentError, AgentTool, AgentToolResult, ToolExecutionMode,
    ToolResultPartial,
};
use rpi_ai::types::Tool;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

fn live(owner: &Weak<Inner>, key: &str, rev: u64) -> bool {
    let Ok(host) = crate::live(owner) else {
        return false;
    };
    let Ok(task) = host.store().and_then(|db| current_work(&db, key, rev))
    else {
        return false;
    };
    !task.archived
        && (!task.is_scheduled_revision()
            || crate::schedules::is_run_authorized(&host, &task))
}

pub(crate) fn bind(
    owner: &Weak<Inner>,
    task: &Task,
    tools: &mut Vec<Arc<dyn AgentTool>>,
) -> Option<Arc<Applications>> {
    let host = owner.upgrade()?;
    let mut apps = host.applications.get()?(task.target())?;
    apps.actions.retain(|action| {
        !action.writes
            && action.name != super::SHOW
            && !host.action.get().is_some_and(|g| g.name == action.name)
    });
    if apps.actions.is_empty() || !(apps.current)() {
        return None;
    }
    let (weak, key, rev) = (owner.clone(), task.id.clone(), task.revision);
    let current = apps.current;
    apps.current = Arc::new(move || live(&weak, &key, rev) && current());
    let apps = Arc::new(apps);
    install(&apps, tools);
    Some(apps)
}

pub(crate) fn install(
    apps: &Arc<Applications>,
    tools: &mut Vec<Arc<dyn AgentTool>>,
) {
    let mut catalog = super::tools(None);
    let read_args: serde_json::Map<_, _> = apps
        .actions
        .iter()
        .flat_map(|a| a.optional_strings)
        .map(|field| (field.to_string(), json!({"type":"string"})))
        .collect();
    let read_schema = json!({"type":"object","properties":read_args,"additionalProperties":false});
    let reads: Vec<_> = apps.actions.iter().map(|a| a.name).collect();
    let summaries: Vec<_> = apps.actions.iter().map(|a| a.summary()).collect();
    let exec = &mut catalog[3];
    exec.2["properties"]["action_name"]["enum"] = json!(reads);
    exec.2["properties"]["json_args"] = read_schema.clone();
    for (name, description, parameters) in catalog {
        let index = tools.iter().position(|t| t.schema().name == name);
        let local = index.map(|i| tools[i].clone());
        let mut schema = if let Some(tool) = &local {
            tool.schema().clone()
        } else {
            Tool {
                name: name.into(),
                description: description.into(),
                parameters: parameters.into(),
                constrained_sampling: None,
            }
        };
        if name == "execute_action" {
            schema.description = format!(
                "Execute one available action with its declared arguments. Read-only applications: {}",
                json!(summaries)
            );
            if local.is_some() {
                let mut params = schema.parameters.as_value().clone();
                let props = &mut params["properties"];
                props["action_name"]["enum"]
                    .as_array_mut()
                    .unwrap()
                    .extend(reads.iter().map(|s| json!(s)));
                let args = &mut props["json_args"];
                if let Some(branches) = args["oneOf"].as_array_mut() {
                    branches.push(read_schema.clone());
                } else {
                    *args = json!({"oneOf":[args,read_schema]});
                }
                schema.parameters = params.into();
            }
        }
        let tool = Arc::new(Combined {
            schema,
            local,
            apps: apps.clone(),
        });
        if let Some(i) = index {
            tools[i] = tool
        } else {
            tools.push(tool)
        }
    }
}

struct Combined {
    schema: Tool,
    local: Option<Arc<dyn AgentTool>>,
    apps: Arc<Applications>,
}

impl Combined {
    fn is_read(&self, args: &Value) -> bool {
        self.apps
            .actions
            .iter()
            .any(|a| args["action_name"] == a.name)
    }
}

#[async_trait::async_trait]
impl AgentTool for Combined {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        &self.schema.name
    }
    fn execution_mode(&self) -> ToolExecutionMode {
        ToolExecutionMode::Sequential
    }
    fn prepare_arguments(&self, args: Value) -> Result<Value, AgentError> {
        if !self.is_read(&args)
            && let Some(local) = &self.local
        {
            return local.prepare_arguments(args);
        }
        self.apps
            .validate(&self.schema.name, &args)
            .map_err(AgentError::Tool)?;
        Ok(args)
    }
    async fn execute(
        &self,
        id: &str,
        args: Value,
        signal: CancellationToken,
        update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let name = self.schema.name.as_str();
        let listing = matches!(name, "list_actions" | "search_actions");
        if signal.is_cancelled() {
            return Err(AgentError::Abort);
        }
        let mut rows = vec![];
        if let Some(local) = &self.local
            && !self.is_read(&args)
        {
            let original = local
                .execute(id, args.clone(), signal.clone(), update)
                .await?;
            if !listing {
                return Ok(original);
            }
            let raw = rpi_ai::Content::text_only(
                &original.clone().into_content(),
                "",
            );
            let Ok(list) = serde_json::from_str::<Vec<Value>>(&raw) else {
                return Ok(original);
            };
            rows = list;
        }
        let raw = signal
            .run_until_cancelled(self.apps.invoke(
                name,
                args.clone(),
                signal.clone(),
                &Default::default(),
            ))
            .await
            .ok_or(AgentError::Abort)?
            .map_err(AgentError::Tool)?;
        if !listing {
            return Ok(AgentToolResult::text(raw));
        }
        let extra = serde_json::from_str::<Vec<Value>>(&raw).map_err(|_| {
            AgentError::Tool("invalid application catalog".into())
        })?;
        rows.extend(extra);
        rows.truncate(args["limit"].as_u64().unwrap_or(25) as usize);
        Ok(AgentToolResult::text(json!(rows).to_string()))
    }
}
