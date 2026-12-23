//! Public progress facts, projected once per history change. Never render tool payloads.
use flowy_agent::ChatLine;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Read,
    Update,
    Search,
    Fetch,
    Dispatch,
    Find,
    Check,
    Other,
}

impl Action {
    fn from_name(name: &str) -> Self {
        match name {
            "read_file" => Self::Read,
            "write_file" | "edit_file" => Self::Update,
            "web_search" => Self::Search,
            "web_fetch" => Self::Fetch,
            "dispatch_work" => Self::Dispatch,
            "glob" | "grep" | "list_dir" | "list_files" => Self::Find,
            "verify_deck" | "verify_artifact" => Self::Check,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Active,
    Done,
    Failed,
    Waiting,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub action: Action,
    pub state: State,
    pub calls: usize,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub url: String,
    pub host: String,
    pub title: Option<String>,
    pub opened: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub groups: Vec<Group>,
    pub sources: Vec<Source>,
}

fn public_source(
    raw: &str,
    title: Option<&str>,
    opened: bool,
) -> Option<Source> {
    let safe = crate::context_chips::validated_external_http_url(raw)?;
    let mut url = url::Url::parse(&safe).ok()?;
    let host = url.domain()?.trim_end_matches('.').to_owned();
    if !host.contains('.')
        || matches!(
            host.rsplit('.').next(),
            Some("local" | "localhost" | "internal" | "lan")
        )
        || url.password().is_some()
        || !url.username().is_empty()
        || url.port().is_some()
        || url.query().is_some_and(|q| {
            q.split('&').any(|pair| {
                !matches!(
                    pair.split('=').next(),
                    Some("id" | "page" | "v" | "p")
                )
            })
        })
    {
        return None;
    }
    url.set_fragment(None);
    let title = title
        .filter(|s| !s.contains(['\\', '?', '/', '@']) && !s.trim().is_empty())
        .map(|s| {
            crate::ports::redact_trace_text(
                &s.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(100)
                    .collect::<String>(),
            )
        });
    Some(Source {
        url: url.to_string(),
        host,
        title,
        opened,
    })
}

fn web_result(
    action: Action,
    text: &str,
    sources: &mut Vec<Source>,
    seen: &mut HashMap<String, usize>,
) -> State {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return State::Unknown;
    };
    let mut add = |item: &serde_json::Value, key: &str, opened: bool| {
        if let Some(raw) = item[key].as_str()
            && let Some(source) =
                public_source(raw, item["title"].as_str(), opened)
        {
            if let Some(&idx) = seen.get(&source.url) {
                sources[idx].opened |= opened;
                if sources[idx].title.is_none() {
                    sources[idx].title = source.title;
                }
            } else {
                seen.insert(source.url.clone(), sources.len());
                sources.push(source);
            }
        }
    };
    match (action, value["status"].as_str()) {
        (Action::Fetch, Some("ok")) => add(&value, "final_url", true),
        (Action::Search, Some("parsed")) => {
            if let Some(items) = value["results"].as_array() {
                for item in items {
                    add(item, "url", false);
                }
            }
        }
        (Action::Search, Some("empty" | "no_new_results")) => {}
        (_, None) => return State::Unknown,
        _ => return State::Failed,
    }
    State::Done
}

impl Progress {
    pub fn owns_action(&self) -> bool {
        self.groups
            .iter()
            .any(|g| matches!(g.state, State::Active | State::Waiting))
    }

    pub(crate) fn project(rows: &[ChatLine], live: bool) -> Self {
        let mut results = HashMap::new();
        for row in rows {
            if let ChatLine::ToolResult {
                call_id,
                text,
                is_error,
            } = row
                && !call_id.is_empty()
            {
                results.entry(call_id).or_insert((text.as_str(), *is_error));
            }
        }
        let mut progress = Self::default();
        let mut seen_ids = HashSet::new();
        let mut seen_urls = HashMap::new();
        let mut targets = HashSet::new();
        let mut boundary = true;
        for row in rows {
            let ChatLine::ToolCall {
                name,
                target,
                call_id,
                running,
            } = row
            else {
                if !matches!(
                    row,
                    ChatLine::ToolResult {
                        is_error: false,
                        ..
                    } | ChatLine::Reasoning { .. }
                ) {
                    boundary = true;
                }
                continue;
            };
            if !call_id.is_empty() && !seen_ids.insert(call_id) {
                continue;
            }
            let action = Action::from_name(name);
            let state = match results.get(call_id).copied() {
                Some(("chat.status_waiting_for_user", _)) if live => {
                    State::Waiting
                }
                Some(("chat.status_waiting_for_user", _)) => State::Unknown,
                Some((_, true)) => State::Failed,
                Some((text, false))
                    if matches!(action, Action::Search | Action::Fetch) =>
                {
                    web_result(
                        action,
                        text,
                        &mut progress.sources,
                        &mut seen_urls,
                    )
                }
                Some((text, false)) if action == Action::Dispatch => {
                    if serde_json::from_str::<serde_json::Value>(text)
                        .is_ok_and(|v| {
                            v["work_id"]
                                .as_str()
                                .is_some_and(|id| !id.trim().is_empty())
                        })
                    {
                        State::Done
                    } else {
                        State::Unknown
                    }
                }
                Some(_) => State::Done,
                None if live && *running => State::Active,
                None => State::Unknown,
            };
            if boundary
                || matches!(action, Action::Other | Action::Dispatch)
                || progress
                    .groups
                    .last()
                    .is_none_or(|g| g.action != action || g.state != state)
            {
                targets.clear();
                progress.groups.push(Group {
                    action,
                    state,
                    calls: 0,
                    files: Vec::new(),
                });
            }
            boundary = matches!(
                state,
                State::Waiting | State::Failed | State::Unknown
            );
            let Some(group) = progress.groups.last_mut() else {
                continue;
            };
            group.calls += 1;
            if matches!(action, Action::Read | Action::Update)
                && targets.insert(target)
                && let Some(base) = target.rsplit(['\\', '/']).next()
                && !base.is_empty()
                && !base.contains(['?', ':', '=', '@', '"', '{', '}'])
                && !base.chars().any(char::is_control)
                && base.contains('.')
            {
                group.files.push(crate::ports::redact_trace_text(base));
            }
        }
        progress
    }
}

#[cfg(test)]
mod tests;
