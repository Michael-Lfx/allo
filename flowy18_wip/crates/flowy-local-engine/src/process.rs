use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

use flowy_core::fs;
#[cfg(unix)]
use rustix::process::{Pid, Signal, kill_process_group};

use super::launch::LOOPBACK_HOST;
use super::{LocalEngineError, LocalEngineSettings};

const READY_POLL_INTERVAL: Duration = Duration::from_millis(500);
const PROBE_IO_TIMEOUT: Duration = Duration::from_secs(3);
/// Strata drains in-flight requests on SIGTERM; give it this long before the
/// process group is killed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
const REAP_POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_PROBE_RESPONSE_BYTES: u64 = 256 * 1024;
/// Used when the engine answers `/v1/models` without a parsable model list;
/// single-model engines ignore the request's `model` field.
const FALLBACK_MODEL_ID: &str = "local";
/// Must not start with `flowy-` or `sk-`, which billing treats as Flowy
/// account credentials.
const API_KEY_PREFIX: &str = "local-";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct EngineChild {
    child: Mutex<Child>,
    stopping: AtomicBool,
}

/// A running engine child. Dropping it asks the engine to shut down and
/// reaps it on a background thread, escalating to a kill after a grace
/// period.
pub struct LocalEngineProcess {
    shared: Arc<EngineChild>,
    port: u16,
    api_key: String,
}

impl std::fmt::Debug for LocalEngineProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalEngineProcess")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl LocalEngineProcess {
    /// Starts the engine on a free loopback port with a fresh per-launch API
    /// key. Engine stdout/stderr are written to `log_path`.
    ///
    /// # Errors
    /// Configuration errors from [`LocalEngineSettings::command`], or
    /// [`LocalEngineError::Spawn`] when the port, log file, or process cannot
    /// be created.
    pub fn spawn(
        settings: &LocalEngineSettings,
        log_path: &Path,
    ) -> Result<Self, LocalEngineError> {
        let port = free_loopback_port().map_err(LocalEngineError::Spawn)?;
        let api_key = random_api_key().map_err(LocalEngineError::Spawn)?;
        let command = settings.command(port, &api_key)?;
        let stdout = fs::create(log_path).map_err(LocalEngineError::Spawn)?;
        let stderr = stdout.try_clone().map_err(LocalEngineError::Spawn)?;
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .envs(command.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        if let Some(dir) = command
            .program
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
        {
            process.current_dir(dir);
        }
        isolate_process_tree(&mut process);
        let child = process.spawn().map_err(LocalEngineError::Spawn)?;
        tracing::info!(
            target: "flowy.local_engine",
            pid = child.id(),
            port,
            program = %command.program.display(),
            "local engine spawned"
        );
        Ok(Self {
            shared: Arc::new(EngineChild {
                child: Mutex::new(child),
                stopping: AtomicBool::new(false),
            }),
            port,
            api_key,
        })
    }

    /// OpenAI-compatible base URL (`http://127.0.0.1:<port>/v1`).
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://{LOOPBACK_HOST}:{}/v1", self.port)
    }

    #[must_use]
    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    /// A `Send` handle for waiting on readiness off the UI thread.
    #[must_use]
    pub fn readiness_probe(&self) -> ReadinessProbe {
        ReadinessProbe {
            shared: Arc::clone(&self.shared),
            port: self.port,
            api_key: self.api_key.clone(),
        }
    }
}

impl Drop for LocalEngineProcess {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);
        terminate(&self.shared);
    }
}

/// Polls the engine until it serves `GET /v1/models`.
pub struct ReadinessProbe {
    shared: Arc<EngineChild>,
    port: u16,
    api_key: String,
}

impl std::fmt::Debug for ReadinessProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadinessProbe")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl ReadinessProbe {
    /// Blocks until the engine is ready and returns the served model id.
    /// Large mixture-of-experts models can take minutes to load, so callers
    /// run this on a worker thread.
    ///
    /// # Errors
    /// [`LocalEngineError::Exited`] if the engine dies first,
    /// [`LocalEngineError::Stopped`] if its [`LocalEngineProcess`] was
    /// dropped, or [`LocalEngineError::Timeout`].
    pub fn wait_until_ready(
        &self,
        timeout: Duration,
    ) -> Result<String, LocalEngineError> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.shared.stopping.load(Ordering::Acquire) {
                return Err(LocalEngineError::Stopped);
            }
            let exited = lock(&self.shared.child)
                .try_wait()
                .map_err(|error| LocalEngineError::Probe(error.to_string()))?;
            if let Some(status) = exited {
                return Err(LocalEngineError::Exited(status.to_string()));
            }
            if let Some(model) = fetch_served_model(self.port, &self.api_key) {
                return Ok(model);
            }
            if Instant::now() >= deadline {
                return Err(LocalEngineError::Timeout(timeout));
            }
            thread::sleep(READY_POLL_INTERVAL);
        }
    }
}

/// Raw HTTP/1.0 over loopback: no system proxy can intercept it, and the
/// response is never chunked.
fn fetch_served_model(port: u16, api_key: &str) -> Option<String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream =
        TcpStream::connect_timeout(&addr, PROBE_IO_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(PROBE_IO_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(PROBE_IO_TIMEOUT)).ok()?;
    let request = format!(
        "GET /v1/models HTTP/1.0\r\nHost: {LOOPBACK_HOST}:{port}\r\n\
         Authorization: Bearer {api_key}\r\nAccept: application/json\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    stream
        .take(MAX_PROBE_RESPONSE_BYTES)
        .read_to_end(&mut raw)
        .ok()?;
    parse_models_response(&raw)
}

/// `Some(model_id)` for an HTTP 200 answer; the first listed model wins.
fn parse_models_response(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.lines().next()?.split_whitespace().nth(1)?;
    if status != "200" {
        return None;
    }
    let model = serde_json::from_str::<serde_json::Value>(body.trim())
        .ok()
        .and_then(|value| {
            value["data"]
                .as_array()?
                .iter()
                .find_map(|entry| entry["id"].as_str().map(str::to_owned))
        })
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| FALLBACK_MODEL_ID.to_owned());
    Some(model)
}

fn free_loopback_port() -> io::Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port())
}

fn random_api_key() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut key = String::from(API_KEY_PREFIX);
    for byte in bytes {
        let _ = write!(key, "{byte:02x}");
    }
    Ok(key)
}

fn terminate(shared: &Arc<EngineChild>) {
    let mut child = lock(&shared.child);
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    request_shutdown(&mut child);
    drop(child);
    let reaper = Arc::clone(shared);
    let spawned = thread::Builder::new()
        .name("flowy-llm-reap".into())
        .spawn(move || reap(&reaper));
    if spawned.is_err() {
        force_kill(&mut lock(&shared.child));
    }
}

fn reap(shared: &EngineChild) {
    let deadline = Instant::now() + SHUTDOWN_GRACE;
    loop {
        {
            let mut child = lock(&shared.child);
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            if Instant::now() >= deadline {
                tracing::warn!(
                    target: "flowy.local_engine",
                    pid = child.id(),
                    "local engine ignored shutdown request; killing"
                );
                force_kill(&mut child);
                return;
            }
        }
        thread::sleep(REAP_POLL_INTERVAL);
    }
}

fn lock(child: &Mutex<Child>) -> MutexGuard<'_, Child> {
    child.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Engines such as Strata fork a native worker; a dedicated process group
/// lets shutdown reach the whole tree.
#[cfg(unix)]
fn isolate_process_tree(command: &mut Command) {
    command.process_group(0);
}

#[cfg(windows)]
fn isolate_process_tree(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(any(unix, windows)))]
fn isolate_process_tree(_command: &mut Command) {}

#[cfg(unix)]
fn request_shutdown(child: &mut Child) {
    if kill_process_group(Pid::from_child(child), Signal::TERM).is_err() {
        let _ = child.kill();
    }
}

#[cfg(not(unix))]
fn request_shutdown(child: &mut Child) {
    let _ = child.kill();
}

#[cfg(unix)]
fn force_kill(child: &mut Child) {
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn force_kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
