//! Detached POSIX `/bin/sh` PID-wait relaunch helper for macOS and Linux.
//!
//! Waits until `parent_pid` has completely exited (releasing `instance.lock`
//! and finishing graceful shutdown) before launching the updated bundle or
//! `AppImage`. All dynamic values pass via positional parameters (`$1..$4`) with
//! zero shell interpolation, and the wait fails closed after a bounded timeout.

use crate::error::UpdateError;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

const DEFAULT_WAIT_TIMEOUT_TENTHS: u32 = 300;

const UNIX_RELAUNCH_SCRIPT: &str = r#"
pid="$1"
target="$2"
timeout_tenths="$3"
mode="$4"
elapsed=0
while kill -0 "$pid" 2>/dev/null; do
    if [ "$elapsed" -ge "$timeout_tenths" ]; then
        exit 1
    fi
    if sleep 0.1 2>/dev/null; then
        elapsed=$((elapsed + 1))
    else
        sleep 1
        elapsed=$((elapsed + 10))
    fi
done
if [ "$mode" = "macos-open" ]; then
    exec /usr/bin/open "$target"
elif [ "$mode" = "linux-exec" ]; then
    exec "$target"
else
    exit 2
fi
"#;

#[cfg(target_os = "macos")]
pub fn spawn_macos_relaunch_after_exit(
    app_bundle: &Path,
    parent_pid: u32,
) -> Result<(), UpdateError> {
    spawn_unix_relaunch(
        parent_pid,
        app_bundle,
        DEFAULT_WAIT_TIMEOUT_TENTHS,
        "macos-open",
        false,
    )
    .map(|_| ())
}

#[cfg(target_os = "linux")]
pub fn spawn_linux_relaunch_after_exit(
    target: &Path,
    parent_pid: u32,
) -> Result<(), UpdateError> {
    spawn_unix_relaunch(
        parent_pid,
        target,
        DEFAULT_WAIT_TIMEOUT_TENTHS,
        "linux-exec",
        true,
    )
    .map(|_| ())
}

fn build_unix_relaunch_command(
    parent_pid: u32,
    target: &Path,
    timeout_tenths: u32,
    mode: &str,
    strip_appimage_env: bool,
) -> Result<Command, UpdateError> {
    if parent_pid == 0 {
        return Err(UpdateError::Install("invalid parent pid".into()));
    }
    if !target.is_absolute() {
        return Err(UpdateError::Install(
            "relaunch target path must be absolute".into(),
        ));
    }
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(UNIX_RELAUNCH_SCRIPT)
        .arg("flowy-ota-relaunch")
        .arg(parent_pid.to_string())
        .arg(target)
        .arg(timeout_tenths.to_string())
        .arg(mode)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if strip_appimage_env {
        // Clear stale FUSE mount variables from the exiting AppImage runtime so
        // the newly replaced AppImage mounts cleanly in its own environment.
        command
            .env_remove("APPDIR")
            .env_remove("APPIMAGE")
            .env_remove("ARGV0")
            .env_remove("OWD");
    }
    Ok(command)
}

fn spawn_unix_relaunch(
    parent_pid: u32,
    target: &Path,
    timeout_tenths: u32,
    mode: &str,
    strip_appimage_env: bool,
) -> Result<Child, UpdateError> {
    build_unix_relaunch_command(
        parent_pid,
        target,
        timeout_tenths,
        mode,
        strip_appimage_env,
    )?
    .spawn()
    .map_err(|error| UpdateError::Install(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn unix_relaunch_waits_for_parent_exit_before_executing_target() {
        let dir = tempfile::tempdir().unwrap();
        let target_dir = dir.path().join("dir with spaces");
        fs::create_dir_all(&target_dir).unwrap();
        let marker = target_dir.join("launched.txt");
        let script = target_dir.join("fake app.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\nprintf 'ok\\n' > \"{}\"\n", marker.display()),
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let mut parent = Command::new("/bin/sh")
            .args(["-c", "exec sleep 0.6"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let parent_pid = parent.id();
        let start = Instant::now();

        let mut waiter =
            spawn_unix_relaunch(parent_pid, &script, 50, "linux-exec", true)
                .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !flowy_core::fs::exists(&marker).unwrap_or(false),
            "target must not launch while parent pid is still alive"
        );

        let _ = parent.wait().unwrap();
        let status = waiter.wait().unwrap();
        assert!(status.success(), "waiter should succeed after parent exits");
        assert!(
            start.elapsed() >= Duration::from_millis(300),
            "waiter returned before parent finished"
        );
        assert_eq!(fs::read_to_string(&marker).unwrap().trim(), "ok");
    }

    #[test]
    fn unix_relaunch_command_strips_appimage_env_and_pins_root_cwd() {
        let cmd = build_unix_relaunch_command(
            42,
            Path::new("/opt/Flowy.AppImage"),
            30,
            "linux-exec",
            true,
        )
        .unwrap();
        assert_eq!(cmd.get_current_dir(), Some(Path::new("/")));
        let envs: Vec<_> = cmd.get_envs().collect();
        for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
            assert!(
                envs.iter()
                    .any(|(k, v)| *k == OsStr::new(key) && v.is_none()),
                "{key} must be explicitly removed from child environment"
            );
        }
    }

    #[test]
    fn unix_relaunch_timeout_fails_closed_without_executing_target() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("should-not-exist.txt");
        let script = dir.path().join("target.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        let mut parent = Command::new("/bin/sh")
            .args(["-c", "exec sleep 5"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut waiter =
            spawn_unix_relaunch(parent.id(), &script, 2, "linux-exec", true)
                .unwrap();
        let status = waiter.wait().unwrap();
        let _ = parent.kill();
        let _ = parent.wait();

        assert!(
            !status.success(),
            "waiter must exit non-zero when parent stays alive past timeout"
        );
        assert!(
            !flowy_core::fs::exists(&marker).unwrap_or(false),
            "target must never run when PID wait times out"
        );
    }

    #[test]
    fn unix_relaunch_rejects_zero_pid_and_relative_targets() {
        assert!(matches!(
            build_unix_relaunch_command(
                0,
                Path::new("/tmp/app"),
                10,
                "linux-exec",
                true,
            ),
            Err(UpdateError::Install(_))
        ));
        assert!(matches!(
            build_unix_relaunch_command(
                42,
                Path::new("-a"),
                10,
                "macos-open",
                false,
            ),
            Err(UpdateError::Install(_))
        ));
        assert!(matches!(
            build_unix_relaunch_command(
                42,
                Path::new("Flowy.AppImage"),
                10,
                "linux-exec",
                true,
            ),
            Err(UpdateError::Install(_))
        ));
    }
}
