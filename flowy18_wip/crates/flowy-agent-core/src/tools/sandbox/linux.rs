//! Bubblewrap launch arguments and readiness probe for Linux Shell tools.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use rpi_tools::ExecutionError;
use rpi_tools::env::ShellOverride;

use super::{
    SandboxAvailability, SandboxBackend, SandboxPolicy,
    linux_bwrap_args_with_auth, unix,
};

const BWRAP: &str = "/usr/bin/bwrap";

pub(super) fn availability() -> &'static SandboxAvailability {
    static AVAILABILITY: OnceLock<SandboxAvailability> = OnceLock::new();
    AVAILABILITY.get_or_init(|| {
        let binary_detected = flowy_core::fs::is_file(BWRAP);
        if binary_detected && probe() {
            SandboxAvailability::Enforced {
                backend: SandboxBackend::LinuxBubblewrap,
            }
        } else {
            SandboxAvailability::Degraded {
                platform: "linux",
                planned_backend: SandboxBackend::LinuxBubblewrap,
                binary_detected,
                reason: "bwrap unavailable or namespace setup failed; active layers: path_guard + shell_policy + process_group_reaping",
            }
        }
    })
}

fn probe() -> bool {
    let policy = SandboxPolicy {
        writable_roots: Vec::new(),
        protected_paths: Vec::new(),
        allow_network: false,
    };
    let shell = shell_override(&policy, Path::new("/"), None);
    let mut command = Command::new(shell.program);
    command.args(shell.args).arg("exit 0");
    unix::probe(command)
}

pub(super) fn prepare_host_auth(
    path: &Path,
) -> Result<PathBuf, ExecutionError> {
    // The branded credential directory is managed by Flowy and survives sign-out.
    flowy_core::fs::create_dir_all_private(path)
        .and_then(|()| flowy_core::fs::canonicalize(path))
        .map_err(|error| {
            unix::setup_error(format!(
                "prepare sandbox auth directory: {error}"
            ))
        })
}

pub(super) fn shell_override(
    policy: &SandboxPolicy,
    cwd: &Path,
    host_auth: Option<&Path>,
) -> ShellOverride {
    let mut args = linux_bwrap_args_with_auth(policy, cwd, host_auth);
    args.extend(["/bin/bash".to_owned(), "-c".to_owned()]);
    ShellOverride {
        program: PathBuf::from(BWRAP),
        args,
    }
}

#[cfg(test)]
mod tests;
