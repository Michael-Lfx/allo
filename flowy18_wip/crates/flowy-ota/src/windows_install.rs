//! Detached Windows post-exit installer handoff.
//!
//! Validates the installer artifact and trusted Windows system binaries in
//! Stage 1, then launches a hidden PowerShell waiter (`CREATE_NO_WINDOW`) in
//! Stage 2 that blocks on `Wait-Process` until `FlowyStudio.exe` has fully
//! exited (releasing executable image locks and `instance.lock`) before
//! invoking the NSIS or MSI installer silently.

use crate::error::UpdateError;
use crate::package::PackageKind;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Child, Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DEFAULT_WAIT_TIMEOUT_SECS: u32 = 30;

/// Static waiter script: reads all dynamic values from environment variables
/// (never interpolated into PowerShell source) and uses cmdlets compatible with
/// Windows PowerShell 5.1 and `ConstrainedLanguageMode`.
const WINDOWS_HANDOFF_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$parentPid = [int]$env:FLOWY_OTA_PARENT_PID
$installer = $env:FLOWY_OTA_INSTALLER_PATH
$kind = $env:FLOWY_OTA_INSTALLER_KIND
$timeoutSec = [int]$env:FLOWY_OTA_WAIT_TIMEOUT_SECS
$msiexec = $env:FLOWY_OTA_MSIEXEC_PATH
Remove-Item Env:\FLOWY_OTA_PARENT_PID, Env:\FLOWY_OTA_INSTALLER_PATH, Env:\FLOWY_OTA_INSTALLER_KIND, Env:\FLOWY_OTA_WAIT_TIMEOUT_SECS, Env:\FLOWY_OTA_MSIEXEC_PATH -ErrorAction SilentlyContinue
if (Get-Process -Id $parentPid -ErrorAction SilentlyContinue) {
    try {
        Wait-Process -Id $parentPid -Timeout $timeoutSec -ErrorAction Stop
    } catch [System.TimeoutException] {
        exit 1
    } catch {
        if (Get-Process -Id $parentPid -ErrorAction SilentlyContinue) { exit 1 }
    }
}
if ($kind -eq 'setup') {
    Start-Process -FilePath $installer -ArgumentList '/S' -WindowStyle Hidden
} elseif ($kind -eq 'msi') {
    if (-not $msiexec) { exit 2 }
    Start-Process -FilePath $msiexec -ArgumentList ('/i "' + $installer + '" /qn /norestart') -WindowStyle Hidden
} else {
    exit 2
}
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsInstallerKind {
    Setup,
    Msi,
}

impl WindowsInstallerKind {
    const fn as_env_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Msi => "msi",
        }
    }
}

/// Validate a verified Windows installer artifact and trusted Windows tooling
/// prior to detached handoff.
pub fn prepare_windows_install(
    path: &Path,
    kind: PackageKind,
) -> Result<(PathBuf, WindowsInstallerKind), UpdateError> {
    let installer_kind = match kind {
        PackageKind::WindowsSetup => WindowsInstallerKind::Setup,
        PackageKind::WindowsMsi => WindowsInstallerKind::Msi,
        PackageKind::MacAppArchive | PackageKind::LinuxAppImage => {
            return Err(UpdateError::PlatformUnsupported);
        }
    };
    validate_windows_installer_path(path)?;
    let _ = resolve_system_binaries(installer_kind)?;
    Ok((path.to_path_buf(), installer_kind))
}

/// Spawn the hidden PowerShell PID waiter that launches the installer once
/// `parent_pid` has exited.
pub fn spawn_windows_installer_after_exit(
    path: &Path,
    kind: WindowsInstallerKind,
    parent_pid: u32,
) -> Result<(), UpdateError> {
    spawn_windows_handoff_child(
        path,
        kind,
        parent_pid,
        DEFAULT_WAIT_TIMEOUT_SECS,
    )
    .map(|_| ())
}

fn validate_local_disk_path_and_chars(path: &Path) -> Result<(), UpdateError> {
    if path.as_os_str().is_empty() {
        return Err(UpdateError::Install("installer path is empty".into()));
    }
    let mut components = path.components();
    let has_local_disk_prefix = matches!(
        (components.next(), components.next()),
        (Some(Component::Prefix(prefix)), Some(Component::RootDir))
            if matches!(prefix.kind(), Prefix::Disk(_))
    );
    if !has_local_disk_prefix {
        return Err(UpdateError::Install(
            "installer path must be a local disk absolute path".into(),
        ));
    }
    for unit in path.as_os_str().encode_wide() {
        if unit < 0x0020 || unit == 0x0022 || unit == 0x007F {
            return Err(UpdateError::Install(
                "installer path contains unsupported control or quote characters"
                    .into(),
            ));
        }
    }
    Ok(())
}

fn validate_no_symlink_or_junction_ancestors(
    path: &Path,
) -> Result<(), UpdateError> {
    for ancestor in path.ancestors().skip(1) {
        if ancestor.parent().is_none() {
            break;
        }
        let meta = flowy_core::fs::symlink_metadata(ancestor)
            .map_err(|error| UpdateError::Install(error.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(UpdateError::Install(
                "update package ancestor must not be a symlink or junction"
                    .into(),
            ));
        }
    }
    Ok(())
}

fn validate_windows_installer_path(path: &Path) -> Result<(), UpdateError> {
    validate_local_disk_path_and_chars(path)?;
    let metadata = match flowy_core::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(UpdateError::NotReady);
        }
        Err(error) => return Err(UpdateError::Install(error.to_string())),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(UpdateError::Install(
            "update package must be a regular file".into(),
        ));
    }
    validate_no_symlink_or_junction_ancestors(path)
}

struct SystemBinaries {
    system_root: PathBuf,
    powershell: PathBuf,
    msiexec: Option<PathBuf>,
}

fn verify_system_executable(
    path: &Path,
    label: &str,
) -> Result<(), UpdateError> {
    validate_local_disk_path_and_chars(path)?;
    let meta = flowy_core::fs::symlink_metadata(path).map_err(|error| {
        UpdateError::Install(format!("{label} is unavailable: {error}"))
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(UpdateError::Install(format!(
            "{label} must be a regular system executable"
        )));
    }
    validate_no_symlink_or_junction_ancestors(path)
}

fn resolve_system_binaries_from(
    system_root: Option<&Path>,
    kind: WindowsInstallerKind,
) -> Result<SystemBinaries, UpdateError> {
    let Some(root) = system_root else {
        return Err(UpdateError::Install(
            "SystemRoot environment variable is missing".into(),
        ));
    };
    validate_local_disk_path_and_chars(root)?;
    let root_meta =
        flowy_core::fs::symlink_metadata(root).map_err(|error| {
            UpdateError::Install(format!("SystemRoot is unavailable: {error}"))
        })?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(UpdateError::Install(
            "SystemRoot must be a local system directory".into(),
        ));
    }

    let powershell = root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    verify_system_executable(&powershell, "Windows PowerShell")?;

    let msiexec = match kind {
        WindowsInstallerKind::Setup => None,
        WindowsInstallerKind::Msi => {
            let candidate = root.join("System32").join("msiexec.exe");
            verify_system_executable(&candidate, "msiexec.exe")?;
            Some(candidate)
        }
    };

    Ok(SystemBinaries {
        system_root: root.to_path_buf(),
        powershell,
        msiexec,
    })
}

fn resolve_system_binaries(
    kind: WindowsInstallerKind,
) -> Result<SystemBinaries, UpdateError> {
    let system_root = std::env::var_os("SystemRoot").map(PathBuf::from);
    resolve_system_binaries_from(system_root.as_deref(), kind)
}

fn build_windows_handoff_command(
    target: &Path,
    kind: WindowsInstallerKind,
    parent_pid: u32,
    timeout_secs: u32,
    bins: &SystemBinaries,
) -> Result<Command, UpdateError> {
    if parent_pid == 0 {
        return Err(UpdateError::Install("invalid parent pid".into()));
    }
    validate_windows_installer_path(target)?;
    let mut command = Command::new(&bins.powershell);
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            WINDOWS_HANDOFF_SCRIPT,
        ])
        // Detach CWD away from the application install directory so the
        // installer can replace files cleanly after FlowyStudio.exe exits.
        .current_dir(&bins.system_root)
        .env("FLOWY_OTA_PARENT_PID", parent_pid.to_string())
        .env("FLOWY_OTA_INSTALLER_PATH", target.as_os_str())
        .env("FLOWY_OTA_INSTALLER_KIND", kind.as_env_str())
        .env("FLOWY_OTA_WAIT_TIMEOUT_SECS", timeout_secs.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(msiexec) = &bins.msiexec {
        command.env("FLOWY_OTA_MSIEXEC_PATH", msiexec.as_os_str());
    } else {
        command.env_remove("FLOWY_OTA_MSIEXEC_PATH");
    }
    Ok(command)
}

fn spawn_windows_handoff_child(
    target: &Path,
    kind: WindowsInstallerKind,
    parent_pid: u32,
    timeout_secs: u32,
) -> Result<Child, UpdateError> {
    let bins = resolve_system_binaries(kind)?;
    build_windows_handoff_command(
        target,
        kind,
        parent_pid,
        timeout_secs,
        &bins,
    )?
    .spawn()
    .map_err(|error| UpdateError::Install(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant};

    #[test]
    fn validate_path_rejects_relative_unc_verbatim_quotes_and_controls() {
        for bad in [
            "",
            "setup.exe",
            r".\setup.exe",
            r"\\evil\share\setup.exe",
            r"\\?\C:\temp\setup.exe",
            r"\\.\C:\temp\setup.exe",
            r#"C:\temp\a"b.msi"#,
            "C:\\temp\\a\nb.msi",
            "C:\\temp\\a\rb.msi",
            "C:\\temp\\a\tb.msi",
        ] {
            assert!(
                validate_local_disk_path_and_chars(Path::new(bad)).is_err(),
                "expected invalid path to be rejected: {bad:?}"
            );
        }
        assert!(
            validate_local_disk_path_and_chars(Path::new(
                r"C:\Users\测试 & $1 (a';b)\Flowy Setup 1.8.2.exe"
            ))
            .is_ok()
        );
    }

    #[test]
    fn resolve_system_binaries_fails_closed_without_valid_system_root() {
        assert!(matches!(
            resolve_system_binaries_from(None, WindowsInstallerKind::Setup),
            Err(UpdateError::Install(_))
        ));
        assert!(matches!(
            resolve_system_binaries_from(
                Some(Path::new("Windows")),
                WindowsInstallerKind::Msi,
            ),
            Err(UpdateError::Install(_))
        ));
        let empty = tempfile::tempdir().unwrap();
        assert!(matches!(
            resolve_system_binaries_from(
                Some(empty.path()),
                WindowsInstallerKind::Setup,
            ),
            Err(UpdateError::Install(_))
        ));
    }

    #[test]
    fn prepare_rejects_missing_directory_and_foreign_package_kind() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-setup.exe");
        assert!(matches!(
            prepare_windows_install(&missing, PackageKind::WindowsSetup),
            Err(UpdateError::NotReady)
        ));
        assert!(matches!(
            prepare_windows_install(dir.path(), PackageKind::WindowsSetup),
            Err(UpdateError::Install(_))
        ));
        let setup = dir.path().join("setup.exe");
        fs::write(&setup, b"stub").unwrap();
        assert!(matches!(
            prepare_windows_install(&setup, PackageKind::MacAppArchive),
            Err(UpdateError::PlatformUnsupported)
        ));
        let (prepared_path, kind) =
            prepare_windows_install(&setup, PackageKind::WindowsMsi).unwrap();
        assert_eq!(prepared_path, setup);
        assert_eq!(kind, WindowsInstallerKind::Msi);
    }

    #[test]
    fn windows_handoff_waits_for_parent_exit_and_passes_silent_flag_with_spaces()
     {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("Flowy Update (Test)");
        fs::create_dir_all(&spaced).unwrap();
        let marker = spaced.join("ran.txt");
        let fake_setup = spaced.join("fake setup.cmd");
        fs::write(
            &fake_setup,
            "@echo off\r\necho %1>\"%~dp0ran.txt.tmp\"\r\nmove /y \"%~dp0ran.txt.tmp\" \"%~dp0ran.txt\" >nul\r\n",
        )
        .unwrap();

        let bins =
            resolve_system_binaries(WindowsInstallerKind::Setup).unwrap();
        let mut parent = Command::new(&bins.powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Milliseconds 1200",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let parent_pid = parent.id();
        let start = Instant::now();

        let mut waiter = spawn_windows_handoff_child(
            &fake_setup,
            WindowsInstallerKind::Setup,
            parent_pid,
            15,
        )
        .unwrap();

        std::thread::sleep(Duration::from_millis(450));
        assert!(
            !flowy_core::fs::exists(&marker).unwrap_or(false),
            "installer must wait until parent pid exits"
        );

        let _ = parent.wait().unwrap();
        let status = waiter.wait().unwrap();
        assert!(status.success(), "waiter must exit 0 after parent exits");
        assert!(
            start.elapsed() >= Duration::from_millis(900),
            "waiter exited before parent finished"
        );

        let output = read_marker_after_handoff(&marker, Duration::from_secs(5));
        assert_eq!(output.trim(), "/S");
    }

    fn read_marker_after_handoff(marker: &Path, timeout: Duration) -> String {
        let effective = flowy_core::test_wait_timeout(timeout);
        let deadline = Instant::now() + effective;
        loop {
            match fs::read_to_string(marker) {
                Ok(text) if !text.trim().is_empty() => return text,
                Ok(text) if Instant::now() >= deadline => panic!(
                    "handoff stub marker {} remained empty after {effective:?} (raw={text:?})",
                    marker.display()
                ),
                Err(err) if Instant::now() >= deadline => panic!(
                    "handoff stub should write marker {} within {effective:?}: {err}",
                    marker.display()
                ),
                Ok(_) | Err(_) => {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }

    #[test]
    fn marker_reader_waits_for_bytes_when_file_is_created_empty_before_flush() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("msi-args.txt");
        // Simulates `cmd.exe` output redirection creating a 0-byte file before
        // flushing the echoed command line under Windows CI runner load.
        fs::File::create(&marker).unwrap();
        let recorded = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(80));
                fs::write(&marker, "/i \"C:\\Flowy.msi\" /qn /norestart\r\n")
                    .unwrap();
            });
            read_marker_after_handoff(&marker, Duration::from_secs(2))
        });
        assert_eq!(recorded.trim(), "/i \"C:\\Flowy.msi\" /qn /norestart");
    }

    #[test]
    fn windows_msi_handoff_passes_quoted_special_char_path_to_msiexec() {
        let dir = tempfile::tempdir().unwrap();
        let tricky = dir.path().join("测试 Flowy $1 (a'b)");
        fs::create_dir_all(&tricky).unwrap();
        let fake_msi = tricky.join("Flowy 1.9.0.msi");
        fs::write(&fake_msi, b"msi-stub").unwrap();
        let marker = tricky.join("msi-args.txt");
        let fake_msiexec = tricky.join("fake-msiexec.cmd");
        fs::write(
            &fake_msiexec,
            "@echo off\r\nchcp 65001 >nul\r\necho %*>\"%~dp0msi-args.txt.tmp\"\r\nmove /y \"%~dp0msi-args.txt.tmp\" \"%~dp0msi-args.txt\" >nul\r\n",
        )
        .unwrap();

        let mut bins =
            resolve_system_binaries(WindowsInstallerKind::Msi).unwrap();
        bins.msiexec = Some(fake_msiexec);

        let mut parent = Command::new(&bins.powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Milliseconds 300",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();

        let mut cmd = build_windows_handoff_command(
            &fake_msi,
            WindowsInstallerKind::Msi,
            parent.id(),
            15,
            &bins,
        )
        .unwrap();
        assert_eq!(cmd.get_current_dir(), Some(bins.system_root.as_path()));
        let mut waiter = cmd.spawn().unwrap();
        let _ = parent.wait().unwrap();
        let status = waiter.wait().unwrap();
        assert!(status.success(), "msi waiter should succeed after exit");

        let recorded =
            read_marker_after_handoff(&marker, Duration::from_secs(5));
        let expected = format!("/i \"{}\" /qn /norestart", fake_msi.display());
        assert_eq!(recorded.trim(), expected);
    }

    #[test]
    fn windows_handoff_timeout_fails_closed_without_launching_installer() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("must-not-run.txt");
        let fake_setup = dir.path().join("fake-setup.cmd");
        fs::write(
            &fake_setup,
            "@echo off\r\necho ran>\"%~dp0must-not-run.txt\"\r\n",
        )
        .unwrap();

        let bins =
            resolve_system_binaries(WindowsInstallerKind::Setup).unwrap();
        let mut parent = Command::new(&bins.powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 8",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();

        let mut waiter = spawn_windows_handoff_child(
            &fake_setup,
            WindowsInstallerKind::Setup,
            parent.id(),
            1,
        )
        .unwrap();
        let status = waiter.wait().unwrap();
        let _ = parent.kill();
        let _ = parent.wait();

        assert!(
            !status.success(),
            "waiter must fail closed with non-zero exit when parent exceeds timeout"
        );
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !flowy_core::fs::exists(&marker).unwrap_or(false),
            "installer must never launch when PID wait times out"
        );
    }

    #[test]
    fn windows_handoff_rejects_zero_pid() {
        let dir = tempfile::tempdir().unwrap();
        let fake_setup = dir.path().join("setup.exe");
        fs::write(&fake_setup, b"stub").unwrap();
        let error = spawn_windows_handoff_child(
            &fake_setup,
            WindowsInstallerKind::Setup,
            0,
            1,
        )
        .unwrap_err();
        assert!(matches!(error, UpdateError::Install(_)));
    }
}
