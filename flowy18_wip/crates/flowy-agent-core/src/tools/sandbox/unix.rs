//! Owns the common Shell execution lifecycle for native Unix sandboxes.

use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rpi_tools::env::{AppendFile, ReadFile};
use rpi_tools::{
    ExecutionEnv, ExecutionError, ExecutionErrorCode, FileContent, FileError,
    FileInfo, FileSystem, OsExecutionEnv, Shell, ShellExecOptions, ShellOutput,
    WriterLease,
};
use tokio_util::sync::CancellationToken;

use super::{SandboxPolicy, detect_sandbox_availability};

const SHELL_ENV: [&str; 8] = [
    "HOME", "LANG", "LANGUAGE", "LC_ALL", "LC_CTYPE", "LOGNAME", "PATH", "TERM",
];

const PROXY_ENV: [&str; 8] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

fn shell_env_allowed(name: &str, value: &str, allow_network: bool) -> bool {
    if SHELL_ENV.contains(&name) {
        return true;
    }
    if !allow_network || !PROXY_ENV.contains(&name) {
        return false;
    }
    if value.contains(['@', '?', '#', '\\'])
        || value.bytes().any(|byte| byte.is_ascii_control())
    {
        return false;
    }
    if matches!(name, "NO_PROXY" | "no_proxy") || value.is_empty() {
        return true;
    }
    let explicit = value.split_once("://");
    let authority = explicit.map_or(value, |(_, authority)| authority);
    if authority
        .strip_suffix('/')
        .unwrap_or(authority)
        .contains('/')
    {
        return false;
    }
    let endpoint = if explicit.is_some() {
        std::borrow::Cow::Borrowed(value)
    } else {
        std::borrow::Cow::Owned(format!("http://{value}"))
    };
    reqwest::Url::parse(&endpoint).is_ok_and(|url| {
        matches!(
            url.scheme(),
            "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
        ) && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.path(), "" | "/")
    })
}

pub(super) fn probe(mut command: Command) -> bool {
    let Ok(mut child) = command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

pub(in crate::tools) fn execution_env(
    cwd: &Path,
    policy: SandboxPolicy,
    host_auth: Option<PathBuf>,
) -> Arc<dyn ExecutionEnv> {
    let inner = OsExecutionEnv::with_cwd(cwd.to_path_buf());
    if detect_sandbox_availability().is_enforced() {
        #[cfg(target_os = "macos")]
        let policy = match host_auth {
            Some(path) => policy.with_protected_path(path),
            None => policy,
        };
        Arc::new(SandboxedExecutionEnv {
            inner,
            policy,
            #[cfg(target_os = "linux")]
            host_auth,
        })
    } else {
        Arc::new(inner)
    }
}

struct SandboxedExecutionEnv {
    inner: OsExecutionEnv,
    policy: SandboxPolicy,
    #[cfg(target_os = "linux")]
    host_auth: Option<PathBuf>,
}

pub(super) fn setup_error(message: impl Into<String>) -> ExecutionError {
    ExecutionError::new(ExecutionErrorCode::SpawnError, message)
}

fn checked_path(path: PathBuf) -> Result<PathBuf, ExecutionError> {
    if path.to_str().is_none() {
        return Err(setup_error("sandbox paths must be valid UTF-8"));
    }
    Ok(path)
}

#[async_trait]
impl Shell for SandboxedExecutionEnv {
    async fn exec<'a>(
        &'a self,
        command: &str,
        mut options: ShellExecOptions<'a>,
    ) -> Result<ShellOutput, ExecutionError> {
        rpi_tools::env::check_cancel_exec(options.cancel)?;
        let cwd = options.cwd.as_deref().unwrap_or_else(|| self.inner.cwd());
        let cwd = checked_path(flowy_core::fs::canonicalize(cwd).map_err(
            |error| {
                setup_error(format!(
                    "resolve sandbox working directory: {error}"
                ))
            },
        )?)?;

        let mut policy = self.policy.clone();
        for root in &mut policy.writable_roots {
            *root = checked_path(
                flowy_core::fs::canonicalize(root.as_path()).map_err(
                    |error| {
                        setup_error(format!(
                            "resolve sandbox workspace: {error}"
                        ))
                    },
                )?,
            )?;
            if *root == Path::new("/") {
                return Err(setup_error(
                    "sandbox cannot make the host root writable",
                ));
            }
        }
        if !policy
            .writable_roots
            .iter()
            .any(|root| cwd.starts_with(root))
        {
            return Err(setup_error(
                "sandbox working directory is outside the workspace",
            ));
        }
        #[cfg(target_os = "linux")]
        let shell = {
            let host_auth = self
                .host_auth
                .as_deref()
                .map(super::linux::prepare_host_auth)
                .transpose()?
                .map(checked_path)
                .transpose()?;
            policy.protected_paths.clear();
            for path in &self.policy.protected_paths {
                match flowy_core::fs::canonicalize(path) {
                    Ok(path) if host_auth.as_ref() == Some(&path) => {}
                    Ok(path) => {
                        policy.protected_paths.push(checked_path(path)?);
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(setup_error(format!(
                            "resolve sandbox protected path: {error}"
                        )));
                    }
                }
            }
            super::linux::shell_override(&policy, &cwd, host_auth.as_deref())
        };
        #[cfg(target_os = "macos")]
        let (shell, _profile) = super::macos::shell_override(&policy)?;
        options.shell = Some(shell);
        options.cwd = Some(cwd);

        let mut env = HashMap::new();
        if options.inherit_env {
            for name in SHELL_ENV.into_iter().chain(PROXY_ENV) {
                if let Ok(value) = std::env::var(name)
                    && shell_env_allowed(name, &value, policy.allow_network)
                {
                    env.insert(name.to_owned(), value);
                }
            }
        }
        if let Some(overrides) = options.env.take() {
            env.extend(overrides.into_iter().filter(|(name, value)| {
                shell_env_allowed(name, value, policy.allow_network)
            }));
        }
        options.inherit_env = false;
        options.env = Some(env);
        self.inner.exec(command, options).await
    }

    async fn cleanup(&self) {
        Shell::cleanup(&self.inner).await;
    }
}

// Pi still owns the host filesystem side of the Shell tool, including output
// spill files. The override applies when spawning the shell subprocess.
#[async_trait]
impl FileSystem for SandboxedExecutionEnv {
    fn cwd(&self) -> &Path {
        self.inner.cwd()
    }

    async fn absolute_path(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.absolute_path(path, cancel).await
    }

    async fn join_path(
        &self,
        parts: &[&str],
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.join_path(parts, cancel).await
    }

    async fn read_text_file(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<String, FileError> {
        self.inner.read_text_file(path, cancel).await
    }

    async fn read_text_lines(
        &self,
        path: &str,
        max_lines: Option<usize>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<String>, FileError> {
        self.inner.read_text_lines(path, max_lines, cancel).await
    }

    async fn read_binary_file(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, FileError> {
        self.inner.read_binary_file(path, cancel).await
    }

    async fn write_file(
        &self,
        path: &str,
        content: FileContent,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.write_file(path, content, cancel).await
    }

    async fn append_file(
        &self,
        path: &str,
        content: FileContent,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.append_file(path, content, cancel).await
    }

    async fn open_append_file(
        &self,
        path: &str,
    ) -> Result<Option<Box<dyn AppendFile>>, FileError> {
        self.inner.open_append_file(path).await
    }

    async fn try_acquire_writer_lease(
        &self,
        path: &str,
    ) -> Result<Option<Box<dyn WriterLease>>, FileError> {
        self.inner.try_acquire_writer_lease(path).await
    }

    async fn sync_file(
        &self,
        path: &str,
        data_only: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.sync_file(path, data_only, cancel).await
    }

    async fn sync_directory(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.sync_directory(path, cancel).await
    }

    async fn open_read_file(
        &self,
        path: &str,
    ) -> Result<Option<Arc<dyn ReadFile>>, FileError> {
        self.inner.open_read_file(path).await
    }

    async fn truncate_file(
        &self,
        path: &str,
        len: u64,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.truncate_file(path, len, cancel).await
    }

    async fn rename_file(
        &self,
        source: &str,
        dest: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.rename_file(source, dest, cancel).await
    }

    async fn file_info(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<FileInfo, FileError> {
        self.inner.file_info(path, cancel).await
    }

    async fn list_dir(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<FileInfo>, FileError> {
        self.inner.list_dir(path, cancel).await
    }

    async fn canonical_path(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.canonical_path(path, cancel).await
    }

    async fn exists(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, FileError> {
        self.inner.exists(path, cancel).await
    }

    async fn create_dir(
        &self,
        path: &str,
        recursive: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.create_dir(path, recursive, cancel).await
    }

    async fn remove(
        &self,
        path: &str,
        recursive: bool,
        force: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        self.inner.remove(path, recursive, force, cancel).await
    }

    async fn create_temp_dir(
        &self,
        prefix: Option<&str>,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.create_temp_dir(prefix, cancel).await
    }

    async fn create_temp_file(
        &self,
        prefix: &str,
        suffix: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.create_temp_file(prefix, suffix, cancel).await
    }

    async fn cleanup(&self) {
        FileSystem::cleanup(&self.inner).await;
    }
}

impl ExecutionEnv for SandboxedExecutionEnv {}

#[cfg(test)]
mod tests;
