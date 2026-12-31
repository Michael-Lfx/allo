//! Morning brief records live inside a host-owned transaction.
//! The application cannot issue SQL or inspect another namespace.
pub trait Records {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn put(&self, key: &str, value: &str) -> Result<(), String>;
    fn list(
        &self,
        prefix: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, String)>, String>;
}

use serde::{Deserialize, Serialize};
pub mod publication;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Action {
    pub name: &'static str,
    pub effect: &'static str,
    pub description: &'static str,
    #[serde(rename = "optionalStrings")]
    pub optional_strings: &'static [&'static str],
}
const HISTORY: Action = Action {
    name: "morning-brief:history",
    effect: "read",
    description: "查阅已发布的晨报和来源，不启动生成。",
    optional_strings: &["cursor"],
};

const GENERATE: Action = Action {
    name: "morning-brief:generate",
    effect: "write",
    description: "用户主动要求晨报或总结今天要处理的事项时，按当前账号额度生成并发到主聊。只查历史不能调用。",
    optional_strings: &[],
};

pub fn actions(enabled: bool) -> &'static [Action] {
    if enabled { &[HISTORY, GENERATE] } else { &[] }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub task_id: String,
    pub revision: u64,
    pub wait_id: String,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Brief {
    pub period: String,
    pub text: String,
    pub sources: Vec<Source>,
    pub message_id: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub items: Vec<Brief>,
    pub next_cursor: Option<String>,
}

fn schema(rows: &dyn Records) -> Result<(), String> {
    match rows.get("schema")?.as_deref() {
        Some("1") => Ok(()),
        None if rows.list("", None, 1)?.is_empty() => Ok(()),
        _ => Err("unsupported morning brief schema".into()),
    }
}

pub fn history(
    rows: &dyn Records,
    enabled: bool,
    before: Option<&str>,
) -> Result<Page, String> {
    const LIMIT: usize = 20;
    if !enabled {
        return Err("application disabled".into());
    }
    schema(rows)?;
    if let Some(key) = before
        && (!key.starts_with("history/") || rows.get(key)?.is_none())
    {
        return Err("expired history cursor".into());
    }
    let mut page = rows.list("history/", before, LIMIT + 1)?;
    let more = page.len() > LIMIT;
    page.truncate(LIMIT);
    let next_cursor = page.last().filter(|_| more).map(|(key, _)| key.clone());
    let items = page
        .iter()
        .map(|(_, value)| {
            let brief: Brief = serde_json::from_str(value)
                .map_err(|_| "invalid brief".to_owned())?;
            if brief.message_id.is_empty()
                || brief.period.is_empty()
                || !run::matches_history(rows, &brief)?
            {
                return Err("invalid brief".to_owned());
            }
            Ok(brief)
        })
        .collect::<Result<_, _>>()?;
    Ok(Page { items, next_cursor })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    pub sources: Vec<Source>,
}

// Work supplies an order, never free-form claims or new source material.
pub fn generate(
    enabled: bool,
    visible: &[Source],
    order: &[String],
) -> Result<Draft, String> {
    if !enabled {
        return Err("application disabled".into());
    }
    if order.len() != visible.len() {
        return Err("source set changed".into());
    }
    let mut current: std::collections::HashMap<_, _> =
        visible.iter().map(|s| (&s.task_id, s)).collect();
    let sources = order
        .iter()
        .map(|id| {
            current
                .remove(id)
                .cloned()
                .ok_or_else(|| "unknown or repeated source".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Draft {
        text: render(&sources)?,
        sources,
    })
}

fn render(sources: &[Source]) -> Result<String, String> {
    if sources.is_empty() {
        return Err("no actionable source".into());
    }
    let mut used = std::collections::HashSet::new();
    let mut lines = vec![format!("今天有 {} 项需要你处理", sources.len())];
    for (index, source) in sources.iter().enumerate() {
        if source.task_id.trim().is_empty()
            || source.revision == 0
            || source.wait_id.trim().is_empty()
            || source.prompt.trim().is_empty()
            || !used.insert(&source.task_id)
        {
            return Err("invalid source reference".into());
        }
        let prompt = source
            .prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        lines.push(format!("{}. {prompt}", index + 1));
    }
    Ok(lines.join("\n"))
}
pub mod run;
