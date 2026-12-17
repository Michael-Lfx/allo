//! Native pi Shell adapter for the existing PowerShell tool. No second process runner.
use crate::types::{CancelToken, ToolExecutionResult};
use rpi_tools::{
    OsExecutionEnv,
    env::{Shell, ShellExecOptions, ShellOverride},
    error::ExecutionErrorCode,
};
use serde_json::json;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Instant,
};

const LIMIT: usize = 64 * 1024;
#[derive(Default)]
struct Capture {
    text: String,
    truncated: bool,
}
impl Capture {
    fn push(&mut self, chunk: &str) {
        if self.truncated {
            return;
        }
        let end = chunk.floor_char_boundary(
            LIMIT.saturating_sub(self.text.len()).min(chunk.len()),
        );
        self.text.push_str(&chunk[..end]);
        self.truncated = end < chunk.len();
    }
}

/// Only the host constructs this invocation after the registry's permission checks.
#[derive(Debug)]
pub struct Invocation {
    pub shell: PathBuf,
    pub variables: HashMap<String, String>,
    pub script: PathBuf,
    pub timeout: f64,
}

impl Invocation {
    pub async fn run(
        self,
        cwd: &Path,
        signal: &CancelToken,
    ) -> ToolExecutionResult {
        let started = Instant::now();
        let env = OsExecutionEnv::with_cwd(cwd.to_owned())
            .with_environment(self.variables);
        let token = signal.inner();
        let mut stdout = Capture::default();
        let mut stderr = Capture::default();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let result = {
            let options = ShellExecOptions {
                shell: Some(ShellOverride {
                    program: self.shell,
                    args: [
                        "-NoLogo",
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                    ]
                    .map(String::from)
                    .to_vec(),
                }),
                timeout: Some(self.timeout.clamp(1., 600.)),
                cancel: Some(&token),
                on_stdout: Some(Box::new(|chunk| stdout.push(chunk))),
                on_stderr: Some(Box::new(|chunk| stderr.push(chunk))),
                ..ShellExecOptions::default()
            };
            // The streamed route avoids pi accumulating unbounded copies of both pipes.
            let path = self.script.to_string_lossy();
            let (result, ()) =
                tokio::join!(env.exec_streamed(&path, options, tx), async {
                    while rx.recv().await.is_some() {}
                });
            result
        };
        let elapsed = started.elapsed().as_millis();
        let (exit, code) = match result {
            _ if signal.is_cancelled() => (None, "CANCELLED"),
            Ok(0) => (Some(0), "OK"),
            Ok(n)
                if stderr.text.contains("ModuleNotFoundError")
                    || stderr.text.contains("MODULE_NOT_FOUND")
                    || stderr.text.contains("Cannot find module") =>
            {
                (Some(n), "DEPENDENCY_MISSING")
            }
            Ok(n) => (Some(n), "SCRIPT_FAILED"),
            Err(e) => {
                stderr.push(&e.message);
                (
                    None,
                    match e.code {
                        ExecutionErrorCode::Aborted => "CANCELLED",
                        ExecutionErrorCode::Timeout => "TIMEOUT",
                        _ => "SHELL_FAILED",
                    },
                )
            }
        };
        tracing::info!(tool="powershell",status=code,exit_code=?exit,duration_ms=%elapsed,"managed shell finished");
        let value = json!({"status":code,"exit_code":exit,"duration_ms":elapsed,
            "stdout":stdout.text,"stderr":stderr.text,
            "stdout_truncated":stdout.truncated,"stderr_truncated":stderr.truncated});
        if code == "OK" {
            ToolExecutionResult::success_value(value)
        } else {
            ToolExecutionResult::error(code, value.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_shell_bounds_multibyte_output() {
        let mut c = Capture::default();
        c.push(&"中".repeat(LIMIT));
        c.push("more");
        assert!(c.truncated);
        assert_eq!(c.text.len(), LIMIT - 1);
    }
}
