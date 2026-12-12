//! Process-global tracing + Sentry panic hook.

use crate::boot::{BootNoteLevel, drain_boot_notes};
use std::path::{Path, PathBuf};
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

const NOISE_SUPPRESSIONS: &[&str] =
    &["hyper_util=warn", "reqwest=warn", "rustls=warn"];

/// Hold for the process lifetime so non-blocking appenders and Sentry flush.
pub struct LogGuards {
    file: Option<tracing_appender::non_blocking::WorkerGuard>,
    _sentry: sentry::ClientInitGuard,
}

impl LogGuards {
    /// Returns whether the rolling file appender initialized successfully.
    #[must_use]
    pub const fn has_file_appender(&self) -> bool {
        self.file.is_some()
    }
}

impl std::fmt::Debug for LogGuards {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("LogGuards")
    }
}

/// Platform log directory (outside the app data root).
#[must_use]
pub fn default_log_dir() -> PathBuf {
    let Some(base) = directories::BaseDirs::new() else {
        return PathBuf::from("Flowy/logs");
    };
    #[cfg(target_os = "macos")]
    {
        base.home_dir().join("Library/Logs/Flowy")
    }
    #[cfg(target_os = "linux")]
    {
        base.state_dir().map_or_else(
            || base.home_dir().join(".local/state/Flowy/logs"),
            |state| state.join("Flowy").join("logs"),
        )
    }
    #[cfg(target_os = "windows")]
    {
        base.data_dir().join("Flowy").join("logs")
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    )))]
    {
        let _ = base;
        PathBuf::from("Flowy/logs")
    }
}

/// Preferred production path: `{data_dir}/logs`.
#[must_use]
pub fn logs_dir_for_data(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

fn build_env_filter(log_level: Option<&str>) -> EnvFilter {
    let user = log_level.unwrap_or("info");
    let suppressions = NOISE_SUPPRESSIONS.join(",");
    EnvFilter::new(format!("{suppressions},{user}"))
}

fn init_sentry() -> sentry::ClientInitGuard {
    let dsn = std::env::var("SENTRY_DSN")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse().ok());
    sentry::init(sentry::ClientOptions {
        dsn,
        release: sentry::release_name!(),
        send_default_pii: false,
        traces_sample_rate: 0.0,
        ..Default::default()
    })
}

fn rolling_log_dir_path(log_dir: &Path) -> PathBuf {
    // RollingFileAppender joins a dated filename (e.g. `2026-12-12.flowy.log`)
    // onto `log_dir`. Probing the joined file ensures directories in the
    // 220..240-byte band also receive the Windows `\\?\` extended-length prefix.
    let probe = log_dir.join("0000-00-00.flowy.log");
    let extended_probe = flowy_core::persistence::windows_extended_path(&probe);
    extended_probe.parent().map_or_else(
        || flowy_core::persistence::windows_extended_path(log_dir),
        Path::to_path_buf,
    )
}

/// Install console + JSON rolling file + Sentry layers. Idempotent via `try_init`.
pub fn init_tracing(log_dir: &Path, log_level: Option<&str>) -> LogGuards {
    let _ = flowy_core::fs::create_dir_all(log_dir);
    let sentry_guard = init_sentry();

    let console_layer = fmt::layer()
        .with_target(true)
        // enable it if human dev need to locate files
        // .with_file(true)
        // .with_line_number(true)
        //
        .with_filter(build_env_filter(log_level));

    let log_dir_os = rolling_log_dir_path(log_dir);
    let (file_layer, file_guard) =
        match tracing_appender::rolling::RollingFileAppender::builder()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_suffix("flowy.log")
            .build(log_dir_os)
        {
            Ok(file_appender) => {
                let (non_blocking, guard) =
                    tracing_appender::non_blocking(file_appender);
                let layer = fmt::layer()
                    .json()
                    .with_writer(non_blocking)
                    .with_ansi(false)
                    .with_target(true)
                    .with_filter(build_env_filter(log_level));
                (Some(layer), Some(guard))
            }
            Err(error) => {
                eprintln!(
                    "[flowy-obs] failed to create Flowy log appender at {}: {error}; continuing with console logging only",
                    log_dir.display()
                );
                (None, None)
            }
        };

    if let Err(error) = tracing_subscriber::registry()
        .with(console_layer)
        .with(file_layer)
        .with(sentry_tracing::layer())
        .try_init()
    {
        eprintln!(
            "[flowy-obs] global subscriber already installed, reusing it: {error}"
        );
    }

    tracing::debug!(
        target: "flowy.boot",
        stage = "init_tracing",
        path = %log_dir.display(),
        level = ?log_level,
        "subscriber installed"
    );

    for (level, message) in drain_boot_notes() {
        match level {
            BootNoteLevel::Info => {
                tracing::debug!(
                    target: "flowy.boot",
                    stage = "init_tracing::boot_note",
                    "{message}"
                );
            }
            BootNoteLevel::Warn => {
                tracing::warn!(
                    target: "flowy.boot",
                    stage = "init_tracing::boot_note",
                    "{message}"
                );
            }
        }
    }

    LogGuards {
        file: file_guard,
        _sentry: sentry_guard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_log_dir_is_nonempty() {
        assert!(!default_log_dir().as_os_str().is_empty());
    }

    #[test]
    fn data_logs_nest_under_root() {
        assert!(
            logs_dir_for_data(Path::new("/tmp/flowy-data")).ends_with("logs")
        );
    }

    #[test]
    fn rolling_log_dir_path_preserves_short_and_relative_paths() {
        assert_eq!(
            rolling_log_dir_path(Path::new("Flowy/logs")),
            PathBuf::from("Flowy/logs")
        );
        #[cfg(not(windows))]
        assert_eq!(
            rolling_log_dir_path(Path::new("/tmp/flowy/logs")),
            PathBuf::from("/tmp/flowy/logs")
        );
    }

    #[cfg(windows)]
    #[test]
    fn rolling_log_dir_path_handles_boundary_and_long_windows_paths() {
        use std::io::Write;
        use std::time::{SystemTime, UNIX_EPOCH};

        // Directory in the 220..240-byte band: bare dir is <240 bytes, yet the
        // dated log file joined by RollingFileAppender crosses 240+ bytes.
        let boundary = PathBuf::from(format!(r"C:\{}", "a".repeat(226)));
        assert!((220..240).contains(&boundary.to_string_lossy().len()));
        assert!(
            rolling_log_dir_path(&boundary)
                .to_string_lossy()
                .starts_with(r"\\?\"),
            "220..240-byte log_dir must receive Windows extended prefix"
        );

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir()
            .join(format!("flowy-obs-longlog-{}-{stamp}", std::process::id()));
        let mut deep_dir = root.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        assert!(
            deep_dir.to_string_lossy().len() > 265,
            "expected deep log_dir > 265 chars, got {}",
            deep_dir.to_string_lossy().len()
        );
        flowy_core::fs::create_dir_all(&deep_dir)
            .expect("create >265-char log dir");

        let log_dir_os = rolling_log_dir_path(&deep_dir);
        let mut appender =
            tracing_appender::rolling::RollingFileAppender::builder()
                .rotation(tracing_appender::rolling::Rotation::DAILY)
                .filename_suffix("flowy.log")
                .build(log_dir_os)
                .expect(
                    "create rolling log appender on >265-char Windows path",
                );
        appender
            .write_all(b"{\"msg\":\"long-path-log-ok\"}\n")
            .expect("write log line");
        appender.flush().expect("flush log line");
        drop(appender);

        let log_files: Vec<_> = flowy_core::fs::read_dir(&deep_dir)
            .expect("read >265-char log dir")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect log entries");
        assert!(
            log_files.iter().any(|entry| {
                entry.file_name().to_string_lossy().ends_with("flowy.log")
            }),
            "expected dated flowy.log inside >265-char log dir"
        );

        flowy_core::fs::remove_dir_all(&root).expect("cleanup >265-char logs");
    }

    #[cfg(windows)]
    #[test]
    fn init_tracing_supports_windows_long_paths_past_265_chars() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-obs-init-longlog-{}-{stamp}",
            std::process::id()
        ));
        let mut deep_dir = root.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        assert!(
            deep_dir.to_string_lossy().len() > 265,
            "expected deep log_dir > 265 chars, got {}",
            deep_dir.to_string_lossy().len()
        );

        let guards = init_tracing(&deep_dir, None);
        assert!(guards.has_file_appender());
        drop(guards);

        let log_files: Vec<_> = flowy_core::fs::read_dir(&deep_dir)
            .expect("read >265-char log dir after init_tracing")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect log entries after init_tracing");
        assert!(
            log_files.iter().any(|entry| {
                entry.file_name().to_string_lossy().ends_with("flowy.log")
            }),
            "expected dated flowy.log inside >265-char log dir"
        );

        let _ = flowy_core::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_tracing_degrades_to_console_when_log_dir_is_unwritable() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-obs-unwritable-{}-{stamp}",
            std::process::id()
        ));
        flowy_core::fs::create_dir_all(&root)
            .expect("create unwritable log test root");
        let blocker = root.join("not-a-directory");
        flowy_core::fs::write(&blocker, b"blocker")
            .expect("write regular file blocking log_dir");

        let guards = init_tracing(&blocker, None);
        assert!(!guards.has_file_appender());
        drop(guards);

        let _ = flowy_core::fs::remove_dir_all(&root);
    }
}
