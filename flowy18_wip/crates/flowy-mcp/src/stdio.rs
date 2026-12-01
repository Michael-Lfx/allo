//! Production stdio connector: spawns the configured server as a child
//! process whose whole process tree dies with the session.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use process_wrap::tokio::{CommandWrap, KillOnDrop};
use rmcp::serve_client;
use rmcp::transport::TokioChildProcess;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::connection::{Connector, McpClientHandler, StderrSink};

/// Connector for `McpTransport::Stdio`.
#[must_use]
pub fn stdio_connector(
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
) -> Connector {
    Arc::new(move |handler: McpClientHandler, stderr: StderrSink| {
        let command = command.clone();
        let args = args.clone();
        let env = env.clone();
        let cwd = cwd.clone();
        Box::pin(async move {
            let mut cmd = rmcp::transport::which_command(&command).map_err(|_| {
                format!(
                    "command not found: \"{command}\". Install it or add it to PATH \
                     (Flowy does not bundle Node or Python)"
                )
            })?;
            cmd.args(&args).envs(&env);
            if let Some(cwd) = &cwd {
                cmd.current_dir(cwd);
            }
            let mut wrapped = CommandWrap::from(cmd);
            wrapped.wrap(KillOnDrop);
            #[cfg(windows)]
            {
                wrapped.wrap(process_wrap::tokio::CreationFlags(
                    windows::Win32::System::Threading::CREATE_NO_WINDOW,
                ));
                wrapped.wrap(process_wrap::tokio::JobObject);
            }
            #[cfg(unix)]
            wrapped.wrap(process_wrap::tokio::ProcessGroup::leader());

            let (transport, stderr_pipe) = TokioChildProcess::builder(wrapped)
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|error| {
                    format!("failed to start \"{command}\": {error}")
                })?;
            if let Some(pipe) = stderr_pipe {
                tokio::spawn(async move {
                    let mut lines = BufReader::new(pipe).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        stderr(line);
                    }
                });
            }
            serve_client(handler, transport)
                .await
                .map_err(|error| format!("MCP initialize failed: {error}"))
        })
    })
}
