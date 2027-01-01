//! In-process capabilities supplied for the current user input. Arguments
//! never carry the calling identity, login, grant or operation key.
use super::{Outcome, matches_text, param};
use crate::{Harness, pi};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ApplicationAction {
    pub name: &'static str,
    pub description: &'static str,
    pub writes: bool,
    pub optional_strings: &'static [&'static str],
}

type Execute = Arc<
    dyn Fn(
            &'static str,
            Value,
            CancellationToken,
        ) -> BoxFuture<'static, Outcome<Value>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct Applications {
    /// Changes whenever the host replaces or revokes a set of actions.
    pub revision: u64,
    pub actions: Vec<ApplicationAction>,
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
    pub execute: Execute,
}

pub type ApplicationResolver =
    Arc<dyn Fn(&str) -> Option<Applications> + Send + Sync>;

impl Harness {
    pub fn register_applications(
        &self,
        resolve: ApplicationResolver,
    ) -> Outcome<()> {
        self.inner
            .applications
            .set(resolve)
            .map_err(|_| "application resolver already installed".into())
    }
}

impl ApplicationAction {
    pub(super) fn summary(&self) -> Value {
        json!({"name":self.name,"description":self.description,
            "sideEffects":if self.writes {"write"} else {"read"},
            "requiresApproval":false, "arguments":self.optional_strings.iter().map(|name|
                json!({"name":name,"type":"string","required":false})).collect::<Vec<_>>()})
    }
}

impl Applications {
    // A missing name can be clarified only when the grant has a single read.
    // No arguments are inferred and no operation is executed here.
    pub(crate) fn correction(&self, args: &Value) -> Option<Self> {
        let fields = args.as_object()?;
        if !(self.current)()
            || fields
                .keys()
                .any(|k| !matches!(k.as_str(), "action_name" | "json_args"))
            || self.validate("execute_action", args).is_ok()
        {
            return None;
        }
        let mut narrowed = self.clone();
        narrowed.actions.retain(|a| {
            !a.writes
                && fields
                    .get("action_name")
                    .is_none_or(|n| n.as_str() == Some(a.name))
        });
        (narrowed.actions.len() == 1).then_some(narrowed)
    }

    pub(crate) fn tools(
        self,
        effects: &Arc<crate::concierge::Effects>,
    ) -> Vec<Arc<dyn rpi_agent::AgentTool>> {
        if self.actions.is_empty() || !(self.current)() {
            return vec![];
        }
        let mut specs = super::tools(None);
        let names = self
            .actions
            .iter()
            .map(|action| action.name)
            .collect::<Vec<_>>();
        // Give the first model request the same granted descriptions and
        // per-action parameters as discovery. An enum alone hides their purpose.
        let catalog = Value::Array(
            self.actions
                .iter()
                .map(ApplicationAction::summary)
                .collect(),
        );
        let execute = format!(
            "Execute one matching action with its declared arguments in json_args. Pass {{}} when none are needed. Never repeat a write. Available actions\n{catalog}"
        );
        specs[3].2["properties"]["action_name"]["enum"] = json!(names);
        let port = Arc::new(self);
        specs
            .into_iter()
            .map(|(name, description, schema)| {
                pi::application(
                    name,
                    if name == "execute_action" {
                        &execute
                    } else {
                        description
                    },
                    schema,
                    port.clone(),
                    effects.clone(),
                )
            })
            .collect()
    }

    fn find(&self, args: &Value) -> Outcome<&ApplicationAction> {
        let name = param(args, "action_name")?;
        self.actions
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| "unknown application action".to_owned())
    }

    pub(crate) fn validate(&self, tool: &str, args: &Value) -> Outcome<()> {
        let fields = args.as_object().ok_or("object arguments required")?;
        match tool {
            "list_actions" if fields.is_empty() => Ok(()),
            "search_actions"
                if fields
                    .keys()
                    .all(|s| matches!(s.as_str(), "query" | "limit"))
                    && args.get("limit").is_none_or(|v| {
                        v.as_u64().is_some_and(|n| (1..=25).contains(&n))
                    }) =>
            {
                param(args, "query").map(|_| ())
            }
            "read_action" if fields.len() == 1 => self.find(args).map(|_| ()),
            "execute_action" if fields.len() == 2 => {
                let action = self.find(args)?;
                let inputs = args["json_args"]
                    .as_object()
                    .ok_or("json_args must be an object")?;
                if inputs.iter().any(|(name, value)| {
                    !action.optional_strings.contains(&name.as_str())
                        || value.as_str().is_none_or(|s| s.trim().is_empty())
                }) {
                    return Err("undeclared application argument".into());
                }
                Ok(())
            }
            _ => Err("invalid application request".into()),
        }
    }

    pub(crate) async fn invoke(
        &self,
        tool: &str,
        args: Value,
        signal: CancellationToken,
        effects: &crate::concierge::Effects,
    ) -> Outcome<String> {
        self.validate(tool, &args)?;
        let discovery = matches!(tool, "list_actions" | "search_actions");
        if signal.is_cancelled() || !(self.current)() {
            return if discovery {
                Ok("[]".into())
            } else {
                Err("application unavailable".into())
            };
        }
        let value = match tool {
            "list_actions" | "search_actions" => {
                let limit = args["limit"].as_u64().unwrap_or(25) as usize;
                let mut rows = Vec::new();
                for action in &self.actions {
                    let row = action.summary();
                    if tool == "list_actions"
                        || matches_text(
                            param(&args, "query")?,
                            &row.to_string(),
                        )?
                    {
                        rows.push(row);
                        if rows.len() == limit {
                            break;
                        }
                    }
                }
                Value::Array(rows)
            }
            "read_action" => self.find(&args)?.summary(),
            "execute_action" => {
                let action = self.find(&args)?;
                if action.writes && !effects.may_start_action() {
                    return Err(
                        "new application write not allowed in this turn".into(),
                    );
                }
                let result = (self.execute)(
                    action.name,
                    args["json_args"].clone(),
                    signal.clone(),
                )
                .await?;
                if signal.is_cancelled() || !(self.current)() {
                    return Err("application result unavailable".into());
                }
                result
            }
            _ => return Err("unknown application command".into()),
        };
        Ok(value.to_string())
    }
}
