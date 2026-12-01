//! `<data_root>/mcp.json`: the user's list of MCP servers.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_FILE_NAME: &str = "mcp.json";

/// Server names become part of model-facing tool names
/// (`mcp__<server>__<tool>`), so they are kept short and ASCII-only.
pub const MAX_SERVER_NAME_LEN: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfig {
    #[serde(default)]
    pub servers: Vec<McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub transport: McpTransport,
    /// Original (server-side) tool names that run without an approval card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_approve: Vec<String>,
    /// Per-call deadline. `None` uses [`DEFAULT_CALL_TIMEOUT_SECS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_timeout_secs: Option<u64>,
}

pub const DEFAULT_CALL_TIMEOUT_SECS: u64 = 120;

const fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("parse {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("invalid MCP server config: {0}")]
    Invalid(String),
}

impl McpServerConfig {
    #[must_use]
    pub fn call_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.call_timeout_secs
                .filter(|secs| *secs > 0)
                .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS),
        )
    }

    #[must_use]
    pub fn provider_id(&self) -> String {
        provider_id(&self.name)
    }
}

/// Stable [`flowy_agent_core::ToolProvider::id`] for a server name.
#[must_use]
pub fn provider_id(server_name: &str) -> String {
    format!("mcp:{server_name}")
}

#[must_use]
pub fn is_valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_SERVER_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !name.contains("__")
}

impl McpConfig {
    #[must_use]
    pub fn path(data_root: &Path) -> PathBuf {
        data_root.join(CONFIG_FILE_NAME)
    }

    /// Load and validate. A missing file is an empty config.
    pub fn load(data_root: &Path) -> Result<Self, ConfigError> {
        let path = Self::path(data_root);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => return Err(ConfigError::Io { path, source }),
        };
        let config: Self = serde_json::from_slice(&bytes)
            .map_err(|source| ConfigError::Parse { path, source })?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, data_root: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let path = Self::path(data_root);
        let bytes = serde_json::to_vec_pretty(self).map_err(|source| {
            ConfigError::Parse {
                path: path.clone(),
                source,
            }
        })?;
        flowy_core::persistence::atomic_write(&path, &bytes)
            .map_err(|source| ConfigError::Io { path, source })
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut seen = std::collections::HashSet::new();
        for server in &self.servers {
            if !is_valid_server_name(&server.name) {
                return Err(ConfigError::Invalid(format!(
                    "server name {:?} must be 1-{MAX_SERVER_NAME_LEN} chars of \
                     [A-Za-z0-9_-] without \"__\"",
                    server.name
                )));
            }
            if !seen.insert(server.name.to_ascii_lowercase()) {
                return Err(ConfigError::Invalid(format!(
                    "duplicate server name {:?}",
                    server.name
                )));
            }
            match &server.transport {
                McpTransport::Stdio { command, .. } => {
                    if command.trim().is_empty() {
                        return Err(ConfigError::Invalid(format!(
                            "server {:?} has an empty command",
                            server.name
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn enabled_servers(&self) -> impl Iterator<Item = &McpServerConfig> {
        self.servers.iter().filter(|server| server.enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio(name: &str) -> McpServerConfig {
        McpServerConfig {
            name: name.into(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "server".into()],
                env: BTreeMap::new(),
                cwd: None,
            },
            auto_approve: Vec::new(),
            call_timeout_secs: None,
        }
    }

    #[test]
    fn parses_minimal_stdio_entry_with_defaults() {
        let config: McpConfig = serde_json::from_str(
            r#"{"servers":[{"name":"fs","transport":{"type":"stdio","command":"npx"}}]}"#,
        )
        .unwrap();
        config.validate().unwrap();
        let server = &config.servers[0];
        assert!(server.enabled);
        assert_eq!(server.auto_approve, Vec::<String>::new());
        assert_eq!(server.call_timeout().as_secs(), DEFAULT_CALL_TIMEOUT_SECS);
        assert_eq!(server.provider_id(), "mcp:fs");
    }

    #[test]
    fn rejects_bad_names_duplicates_and_empty_commands() {
        for bad in ["", "a b", "has__double", "名字", &"x".repeat(33)] {
            let config = McpConfig {
                servers: vec![stdio(bad)],
            };
            assert!(config.validate().is_err(), "{bad:?} should be rejected");
        }
        let dup = McpConfig {
            servers: vec![stdio("fs"), stdio("FS")],
        };
        assert!(dup.validate().is_err());
        let mut empty = stdio("fs");
        empty.transport = McpTransport::Stdio {
            command: "  ".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
        };
        assert!(
            McpConfig {
                servers: vec![empty]
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn missing_file_is_empty_and_save_roundtrips() {
        let root = std::env::temp_dir().join(format!(
            "flowy-mcp-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert_eq!(McpConfig::load(&root).unwrap(), McpConfig::default());
        let config = McpConfig {
            servers: vec![stdio("fs")],
        };
        config.save(&root).unwrap();
        assert_eq!(McpConfig::load(&root).unwrap(), config);
        let _ = std::fs::remove_dir_all(&root);
    }
}
