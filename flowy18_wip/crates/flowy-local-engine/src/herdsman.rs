//! Discover a Herdsman engine that is already running on this computer.
//!
//! Herdsman publishes its listen address on a Windows named pipe. Chat uses
//! the engine's own OpenAI-compatible endpoint and the running model's name.
//! The Token Router is ignored: it can hand that same name to a cloud
//! upstream. This module only parses that protocol. The app owns the pipe,
//! the model poll, and the route.

use std::collections::BTreeMap;

/// Windows status pipe Herdsman opens for local clients.
pub const DEFAULT_STATUS_PIPE: &str = r"\\.\pipe\Herdsman-status";
const STATUS_NAME_ENV: &str = "HERDSMAN_STATUS_PIPE";
const MAX_CONTEXT_TOKENS: f64 = 10_000_000.0;

/// Loopback chat base and the engine's model-list URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdsmanLink {
    pub base_url: String,
    pub api_key: String,
    pub models_url: String,
}

/// One running text or multimodal model the user can select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdsmanChatModel {
    pub id: String,
    pub context_limit: Option<u64>,
    pub multimodal: bool,
}

/// The pipe buffer contained JSON that is not a status object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidStatusPayload;

/// One status object pulled from the pipe buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusFrame {
    /// The buffer ends in the middle of a JSON object.
    Incomplete,
    /// A complete object that must not be dialed (missing key, or not loopback).
    Offline,
    /// A loopback chat endpoint. `models_url` is empty until the engine
    /// publishes a loopback model-list address.
    Online(HerdsmanLink),
}

#[derive(Debug, serde::Deserialize)]
struct HerdsmanStatus {
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    openai_endpoint: Option<String>,
    #[serde(default)]
    token_router_api_key: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct HerdsmanModel {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    runtime_info: Option<HerdsmanRuntimeInfo>,
}

#[derive(Debug, serde::Deserialize)]
struct HerdsmanRuntimeInfo {
    #[serde(default)]
    context_size: f64,
    #[serde(default)]
    run_status: String,
}

/// Pipe path, or [`DEFAULT_STATUS_PIPE`] when the override is unset.
#[must_use]
pub fn status_pipe_path() -> String {
    std::env::var(STATUS_NAME_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_STATUS_PIPE.to_owned())
}

/// Take one status object from a pipe buffer.
///
/// Invalid JSON is an error so the caller can drop the connection. A split
/// multibyte character or a truncated object returns [`StatusFrame::Incomplete`]
/// and leaves the bytes in `buffer`.
pub fn take_status_frame(
    buffer: &mut Vec<u8>,
) -> Result<StatusFrame, InvalidStatusPayload> {
    let Some(status) = pop_status(buffer)? else {
        return Ok(StatusFrame::Incomplete);
    };
    Ok(link_from_status(&status)
        .map_or(StatusFrame::Offline, StatusFrame::Online))
}

/// Running chat models from a Herdsman `GET /api/v1/models` body.
///
/// An empty success means nothing is currently running. Invalid JSON is an
/// error so a failed poll is not mistaken for an empty catalog.
pub fn running_chat_models(
    payload: &str,
) -> Result<Vec<HerdsmanChatModel>, InvalidStatusPayload> {
    let models: Vec<HerdsmanModel> =
        serde_json::from_str(payload).map_err(|_| InvalidStatusPayload)?;
    Ok(running_models(&models))
}

fn pop_status(
    buffer: &mut Vec<u8>,
) -> Result<Option<HerdsmanStatus>, InvalidStatusPayload> {
    let text = match std::str::from_utf8(buffer) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => return Ok(None),
        Err(_) => return Err(InvalidStatusPayload),
    };
    let start = text
        .find(|ch: char| !ch.is_whitespace())
        .unwrap_or(text.len());
    if start == text.len() {
        buffer.clear();
        return Ok(None);
    }
    let slice = &text[start..];
    let mut stream =
        serde_json::Deserializer::from_str(slice).into_iter::<HerdsmanStatus>();
    match stream.next() {
        Some(Ok(status)) => {
            let consumed = start + stream.byte_offset();
            buffer.drain(..consumed.min(buffer.len()));
            Ok(Some(status))
        }
        Some(Err(error)) if error.is_eof() => Ok(None),
        Some(Err(_)) => Err(InvalidStatusPayload),
        None => Ok(None),
    }
}

fn link_from_status(status: &HerdsmanStatus) -> Option<HerdsmanLink> {
    let base_url =
        normalize_loopback_endpoint(status.openai_endpoint.as_deref())?;
    let api_key =
        sanitize_api_key(status.token_router_api_key.as_deref().unwrap_or(""))?;
    let models_url = models_url(&status.endpoint).unwrap_or_default();
    Some(HerdsmanLink {
        base_url,
        api_key,
        models_url,
    })
}

fn sanitize_api_key(raw: &str) -> Option<String> {
    let key = raw.trim();
    if key.is_empty()
        || key
            .bytes()
            .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
    {
        None
    } else {
        Some(key.to_owned())
    }
}

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "0.0.0.0" | "::1")
}

fn parse_loopback_http(raw: &str) -> Option<url::Url> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if !is_loopback_host(&host) {
        return None;
    }
    // Herdsman publishes the listen address `0.0.0.0`. That host is not a
    // dial target on Windows, so model polling and chat both use loopback.
    if host == "0.0.0.0" {
        url.set_host(Some("127.0.0.1")).ok()?;
    }
    Some(url)
}

fn normalize_loopback_endpoint(raw: Option<&str>) -> Option<String> {
    let input = raw.map(str::trim).filter(|value| !value.is_empty())?;
    let mut url = parse_loopback_http(input)?;
    let path = url.path();
    if path.is_empty() || path == "/" {
        url.set_path("/v1");
    }
    let mut rendered = url.to_string();
    if rendered.ends_with('/') {
        rendered.pop();
    }
    Some(rendered)
}

fn models_url(endpoint: &str) -> Option<String> {
    let mut url = parse_loopback_http(endpoint)?;
    let path = url.path().trim_end_matches('/');
    let joined = if path.is_empty() {
        "/api/v1/models".to_owned()
    } else {
        format!("{path}/api/v1/models")
    };
    url.set_path(&joined);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

fn wire_model_id(model: &HerdsmanModel) -> Option<String> {
    let name = model.name.trim();
    let id = model.id.trim();
    let raw = if name.is_empty() { id } else { name };
    if raw.is_empty()
        || raw
            .bytes()
            .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
    {
        None
    } else {
        Some(raw.to_owned())
    }
}

fn is_running_chat_model(model: &HerdsmanModel) -> bool {
    (model.kind == "text-generation" || model.kind == "multimodal")
        && model.status == "installed"
        && model
            .runtime_info
            .as_ref()
            .is_some_and(|info| info.run_status == "running")
}

fn context_tokens(value: f64) -> Option<u64> {
    if !value.is_finite() || value < 1.0 || value > MAX_CONTEXT_TOKENS {
        return None;
    }
    Some(value.floor() as u64)
}

fn running_models(models: &[HerdsmanModel]) -> Vec<HerdsmanChatModel> {
    let mut by_id = BTreeMap::<String, HerdsmanChatModel>::new();
    for model in models.iter().filter(|model| is_running_chat_model(model)) {
        let Some(id) = wire_model_id(model) else {
            continue;
        };
        let context_limit = model
            .runtime_info
            .as_ref()
            .and_then(|info| context_tokens(info.context_size));
        let multimodal = model.kind == "multimodal";
        match by_id.get_mut(&id) {
            Some(existing) => {
                let richer = context_limit > existing.context_limit;
                if richer {
                    existing.context_limit = context_limit;
                }
                if multimodal
                    && (richer || context_limit == existing.context_limit)
                {
                    existing.multimodal = true;
                }
            }
            None => {
                by_id.insert(
                    id.clone(),
                    HerdsmanChatModel {
                        id,
                        context_limit,
                        multimodal,
                    },
                );
            }
        }
    }
    by_id.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::{
        HerdsmanChatModel, StatusFrame, running_chat_models, take_status_frame,
    };

    fn online(json: &str) -> Option<super::HerdsmanLink> {
        let mut buffer = json.as_bytes().to_vec();
        let frame = take_status_frame(&mut buffer).ok()?;
        let super::StatusFrame::Online(link) = frame else {
            return None;
        };
        buffer.is_empty().then_some(link)
    }

    #[test]
    fn local_endpoint_rewrites_unspecified_host_and_rejects_remote() {
        let link = online(
            r#"{"endpoint":"http://0.0.0.0:8080","openai_endpoint":"http://0.0.0.0:8080","token_router_api_key":"secret"}"#,
        );
        assert_eq!(
            link.as_ref().map(|item| item.base_url.as_str()),
            Some("http://127.0.0.1:8080/v1")
        );
        assert_eq!(
            link.as_ref().map(|item| item.models_url.as_str()),
            Some("http://127.0.0.1:8080/api/v1/models")
        );
        assert_eq!(
            link.as_ref().map(|item| item.api_key.as_str()),
            Some("secret")
        );

        let explicit = online(
            r#"{"endpoint":"http://127.0.0.1:9","openai_endpoint":"http://127.0.0.1:18080/v1/","token_router_endpoint":"http://127.0.0.1:16621/v1","token_router_api_key":"secret"}"#,
        );
        assert_eq!(
            explicit.as_ref().map(|item| item.base_url.as_str()),
            Some("http://127.0.0.1:18080/v1")
        );
        assert_eq!(
            explicit.as_ref().map(|item| item.models_url.as_str()),
            Some("http://127.0.0.1:9/api/v1/models")
        );

        let mut remote = br#"{"openai_endpoint":"http://10.0.0.8:18080/v1","token_router_api_key":"secret"}"#.to_vec();
        assert!(matches!(
            take_status_frame(&mut remote),
            Ok(StatusFrame::Offline)
        ));
        let mut missing_key = br#"{"openai_endpoint":"http://127.0.0.1:18080/v1","endpoint":"http://127.0.0.1:9"}"#.to_vec();
        assert!(matches!(
            take_status_frame(&mut missing_key),
            Ok(StatusFrame::Offline)
        ));
        let mut file = br#"{"openai_endpoint":"file:///etc/passwd","token_router_api_key":"secret"}"#.to_vec();
        assert!(matches!(
            take_status_frame(&mut file),
            Ok(StatusFrame::Offline)
        ));
    }

    #[test]
    fn status_buffer_waits_for_a_split_object() {
        let mut partial = br#"{"endpoint":"http://127."#.to_vec();
        assert!(matches!(
            take_status_frame(&mut partial),
            Ok(StatusFrame::Incomplete)
        ));
        assert_ne!(partial, b"");
        let mut junk = b"true".to_vec();
        assert!(take_status_frame(&mut junk).is_err());
    }

    #[test]
    fn running_models_keep_chat_names_context_and_vision() {
        let payload = r#"[
            {"id":"qwen-id","name":"Qwen2.5-7B","type":"text-generation","status":"installed","runtime_info":{"context_size":8192,"run_status":"running"}},
            {"name":"Qwen2.5-7B","type":"text-generation","status":"installed","runtime_info":{"context_size":4096,"run_status":"running"}},
            {"id":"llava-id","name":"LLaVA","type":"multimodal","status":"installed","runtime_info":{"context_size":32768,"run_status":"running"}},
            {"name":"Tiny","type":"text-generation","status":"installed","runtime_info":{"run_status":"running"}},
            {"name":"Old","type":"text-generation","status":"installed","runtime_info":{"context_size":99999,"run_status":"stopped"}},
            {"name":"embed","type":"embedding","status":"installed","runtime_info":{"context_size":4096,"run_status":"running"}}
        ]"#;
        let running = running_chat_models(payload).ok();
        assert_eq!(
            running.as_deref(),
            Some(
                [
                    HerdsmanChatModel {
                        id: "LLaVA".into(),
                        context_limit: Some(32768),
                        multimodal: true,
                    },
                    HerdsmanChatModel {
                        id: "Qwen2.5-7B".into(),
                        context_limit: Some(8192),
                        multimodal: false,
                    },
                    HerdsmanChatModel {
                        id: "Tiny".into(),
                        context_limit: None,
                        multimodal: false,
                    },
                ]
                .as_slice()
            )
        );
        assert!(running_chat_models("not-json").is_err());
        assert_eq!(
            running_chat_models("[]").ok().as_deref(),
            Some([].as_slice())
        );
    }
}
