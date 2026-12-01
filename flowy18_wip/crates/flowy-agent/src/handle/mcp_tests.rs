//! Boot-path tests for MCP wiring. Provider mounting, Deferred exposure and
//! approval cards are covered generically in `provider_tests.rs`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use flowy_mcp::{McpConfig, McpServerConfig, McpServerStatus, McpTransport};

use super::AgentHandle;
use crate::config::LlmConfig;

struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> ScratchDir {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "flowy-mcp-wiring-{tag}-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    ScratchDir(root)
}

fn offline_handle(root: &std::path::Path) -> AgentHandle {
    AgentHandle::with_config(
        root.to_path_buf(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    )
}

fn ghost_server(name: &str, enabled: bool) -> McpServerConfig {
    McpServerConfig {
        name: name.into(),
        enabled,
        transport: McpTransport::Stdio {
            command: "flowy-definitely-missing-mcp-server-binary".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
        },
        auto_approve: Vec::new(),
        call_timeout_secs: None,
    }
}

fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool, msg: &str) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for: {msg}");
}

#[test]
fn boot_reads_mcp_json_and_reports_failed_server_without_provider() {
    let dir = scratch("boot");
    McpConfig {
        servers: vec![ghost_server("ghost", true)],
    }
    .save(&dir.0)
    .unwrap();
    let handle = offline_handle(&dir.0);

    wait_until(
        Duration::from_secs(10),
        || {
            matches!(
                handle.mcp_statuses().as_slice(),
                [(name, McpServerStatus::Failed { message })]
                    if name == "ghost" && message.contains("command not found")
            )
        },
        "ghost server reported as failed with a command-not-found message",
    );
    assert!(
        !handle
            .registered_tool_provider_ids()
            .iter()
            .any(|id| id == "mcp:ghost"),
        "a server that never connected must not register a provider"
    );
}

#[test]
fn apply_mcp_config_persists_and_stops_disabled_servers() {
    let dir = scratch("apply");
    let handle = offline_handle(&dir.0);
    assert_eq!(handle.mcp_statuses(), Vec::new());

    let enabled = McpConfig {
        servers: vec![ghost_server("ghost", true)],
    };
    handle.apply_mcp_config(&enabled).unwrap();
    assert_eq!(handle.mcp_config().unwrap(), enabled);
    assert_eq!(handle.mcp_statuses().len(), 1);

    let disabled = McpConfig {
        servers: vec![ghost_server("ghost", false)],
    };
    handle.apply_mcp_config(&disabled).unwrap();
    assert_eq!(handle.mcp_config().unwrap(), disabled);
    assert_eq!(handle.mcp_statuses(), Vec::new());

    let invalid = McpConfig {
        servers: vec![ghost_server("bad name", true)],
    };
    assert!(handle.apply_mcp_config(&invalid).is_err());
    assert_eq!(handle.mcp_config().unwrap(), disabled);
}

#[test]
fn broken_mcp_json_leaves_mcp_disabled_and_agent_usable() {
    let dir = scratch("broken");
    std::fs::write(McpConfig::path(&dir.0), b"{ not json").unwrap();
    let handle = offline_handle(&dir.0);
    assert_eq!(handle.mcp_statuses(), Vec::new());
    assert!(handle.mcp_config().is_err());
    handle.create_home_session().unwrap();
}

#[test]
fn reloading_broken_mcp_json_stops_existing_servers() {
    let dir = scratch("reload-broken");
    let config = McpConfig {
        servers: vec![ghost_server("ghost", true)],
    };
    config.save(&dir.0).unwrap();
    let handle = offline_handle(&dir.0);
    assert_eq!(handle.mcp_statuses().len(), 1);

    std::fs::write(McpConfig::path(&dir.0), b"{ not json").unwrap();
    assert!(handle.reload_mcp_config().is_err());
    let empty: [(String, flowy_mcp::McpServerStatus); 0] = [];
    assert_eq!(handle.mcp_statuses().as_slice(), empty);
    assert!(
        handle
            .registered_tool_provider_ids()
            .iter()
            .all(|id| { !id.starts_with("mcp:") })
    );
}
