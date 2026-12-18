//! Discover a Herdsman engine that is already running and list its chat models.
//!
//! The engine is not launched by Flowy. On Windows a background thread holds
//! the status pipe and another polls the loopback model list. Other platforms
//! stay empty: the status channel is a Windows named pipe.

#[cfg(windows)]
use std::io::{Read, Write};
#[cfg(windows)]
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use flowy_agent::LlmConfig;
use flowy_local_engine::{HerdsmanChatModel, HerdsmanLink};
#[cfg(windows)]
use flowy_local_engine::{
    StatusFrame, running_chat_models, status_pipe_path, take_status_frame,
};
use gpui::{Context, EventEmitter, Task};

#[cfg(windows)]
const POLL_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(windows)]
const STATUS_BUFFER_LIMIT: usize = 64 * 1024;

/// Latest discovery result. `models_known` is false until a model-list request
/// succeeds, so a slow first poll is not treated as "nothing is running".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::app) struct HerdsmanSnapshot {
    pub link: Option<HerdsmanLink>,
    pub models: Vec<HerdsmanChatModel>,
    pub models_known: bool,
}

#[derive(Clone, Debug)]
pub(in crate::app) enum HerdsmanEvent {
    Changed,
}

pub(in crate::app) struct HerdsmanRuntime {
    snapshot: HerdsmanSnapshot,
    stop: Arc<AtomicBool>,
    watch: Option<Task<()>>,
}

impl EventEmitter<HerdsmanEvent> for HerdsmanRuntime {}

impl Drop for HerdsmanRuntime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl HerdsmanRuntime {
    pub(in crate::app) fn new(cx: &mut Context<'_, Self>) -> Self {
        let shared = Arc::new(Mutex::new(HerdsmanSnapshot::default()));
        let stop = Arc::new(AtomicBool::new(false));
        start_discovery(Arc::clone(&shared), Arc::clone(&stop));
        let watch_shared = Arc::clone(&shared);
        let watch = cx.spawn(async move |runtime, cx| {
            let mut previous = HerdsmanSnapshot::default();
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let next = lock(&watch_shared).clone();
                if next == previous {
                    continue;
                }
                previous = next.clone();
                if runtime
                    .update(cx, |runtime, cx| {
                        runtime.snapshot = next;
                        cx.emit(HerdsmanEvent::Changed);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            snapshot: HerdsmanSnapshot::default(),
            stop,
            watch: Some(watch),
        }
    }

    pub(in crate::app) fn snapshot(&self) -> HerdsmanSnapshot {
        self.snapshot.clone()
    }

    /// Asks the discovery threads to exit. A blocked pipe read finishes when
    /// the engine closes the pipe or the process ends.
    pub(in crate::app) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.watch.take();
    }
}

/// Chat route for one running Herdsman model.
pub(in crate::app) fn herdsman_config(
    link: &HerdsmanLink,
    model: &HerdsmanChatModel,
) -> LlmConfig {
    let mut config = LlmConfig::for_local_engine(
        link.base_url.clone(),
        link.api_key.clone(),
        model.id.clone(),
    );
    config.context_window = model.context_limit.unwrap_or(0);
    config.supports_vision = Some(model.multimodal);
    config
}

fn lock(slot: &Mutex<HerdsmanSnapshot>) -> MutexGuard<'_, HerdsmanSnapshot> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn start_discovery(
    shared: Arc<Mutex<HerdsmanSnapshot>>,
    stop: Arc<AtomicBool>,
) {
    #[cfg(windows)]
    {
        let pipe_shared = Arc::clone(&shared);
        let pipe_stop = Arc::clone(&stop);
        spawn_worker("flowy-herd-pipe", move || {
            pipe_loop(&pipe_shared, &pipe_stop);
        });
        spawn_worker("flowy-herd-poll", move || poll_loop(&shared, &stop));
    }
    #[cfg(not(windows))]
    {
        let _ = (shared, stop);
    }
}

#[cfg(windows)]
fn spawn_worker(name: &'static str, work: impl FnOnce() + Send + 'static) {
    let spawned =
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                if std::panic::catch_unwind(AssertUnwindSafe(work)).is_err() {
                    tracing::error!(thread = name, "herdsman worker panicked");
                }
            });
    if let Err(error) = spawned {
        tracing::error!(
            %error,
            thread = name,
            "herdsman worker failed to start"
        );
    }
}

#[cfg(windows)]
fn pipe_loop(slot: &Mutex<HerdsmanSnapshot>, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        if let Err(error) = hold_pipe(slot, stop) {
            tracing::debug!(
                target: "flowy.herdsman",
                %error,
                "herdsman status pipe unavailable"
            );
        }
        publish_link(slot, None);
        pause(stop, POLL_INTERVAL);
    }
}

#[cfg(windows)]
fn hold_pipe(
    slot: &Mutex<HerdsmanSnapshot>,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let mut pipe = flowy_core::fs::open_with(
        status_pipe_path(),
        std::fs::OpenOptions::new().read(true).write(true),
    )?;
    pipe.write_all(b"/status")?;
    pipe.flush()?;
    let mut buffer = Vec::new();
    let mut scratch = [0u8; 4096];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let read = pipe.read(&mut scratch)?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "herdsman status pipe closed",
            ));
        }
        if buffer.len().saturating_add(read) > STATUS_BUFFER_LIMIT {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "herdsman status payload exceeded the buffer limit",
            ));
        }
        buffer.extend_from_slice(&scratch[..read]);
        loop {
            match take_status_frame(&mut buffer) {
                Ok(StatusFrame::Incomplete) => break,
                Ok(StatusFrame::Online(link)) => publish_link(slot, Some(link)),
                Ok(StatusFrame::Offline) => publish_link(slot, None),
                Err(flowy_local_engine::InvalidStatusPayload) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "herdsman status payload was not valid JSON",
                    ));
                }
            }
        }
    }
}

#[cfg(windows)]
fn poll_loop(slot: &Mutex<HerdsmanSnapshot>, stop: &AtomicBool) {
    let client = match flowy_net::configure(
        reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(4)),
    )
    .build()
    {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(
                target: "flowy.herdsman",
                %error,
                "herdsman model poll client unavailable"
            );
            return;
        }
    };
    while !stop.load(Ordering::Relaxed) {
        poll_once(&client, slot);
        let wait = if lock(slot).models_known {
            POLL_INTERVAL
        } else {
            Duration::from_secs(1)
        };
        pause(stop, wait);
    }
}

#[cfg(windows)]
fn poll_once(
    client: &reqwest::blocking::Client,
    slot: &Mutex<HerdsmanSnapshot>,
) {
    let url = lock(slot).link.as_ref().and_then(|link| {
        let url = link.models_url.clone();
        (!url.is_empty()).then_some(url)
    });
    let Some(url) = url else {
        return;
    };
    match fetch_models(client, &url) {
        Ok(models) => store_models(slot, &url, models),
        Err(error) => {
            tracing::debug!(
                target: "flowy.herdsman",
                %error,
                "herdsman model list unavailable"
            );
        }
    }
}

#[cfg(windows)]
fn fetch_models(
    client: &reqwest::blocking::Client,
    url: &str,
) -> Result<Vec<HerdsmanChatModel>, String> {
    let response = client.get(url).send().map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("model list returned {}", response.status()));
    }
    let body = response.text().map_err(|error| error.to_string())?;
    running_chat_models(&body)
        .map_err(|_| "model list was not valid JSON".to_owned())
}

#[cfg(windows)]
fn store_models(
    slot: &Mutex<HerdsmanSnapshot>,
    url: &str,
    models: Vec<HerdsmanChatModel>,
) {
    let mut current = lock(slot);
    if current.link.as_ref().map(|link| link.models_url.as_str()) != Some(url) {
        return;
    }
    if current.models_known && current.models == models {
        return;
    }
    let count = models.len();
    current.models = models;
    current.models_known = true;
    drop(current);
    if count > 0 {
        tracing::info!(
            target: "flowy.herdsman",
            count,
            "herdsman chat models are available"
        );
    }
}

#[cfg(windows)]
fn publish_link(slot: &Mutex<HerdsmanSnapshot>, link: Option<HerdsmanLink>) {
    let mut current = lock(slot);
    let same_url = current.link.as_ref().map(|item| item.models_url.as_str())
        == link.as_ref().map(|item| item.models_url.as_str());
    let same_route = current
        .link
        .as_ref()
        .map(|item| (item.base_url.as_str(), item.api_key.as_str()))
        == link
            .as_ref()
            .map(|item| (item.base_url.as_str(), item.api_key.as_str()));
    if same_url && same_route && current.link.is_some() == link.is_some() {
        return;
    }
    current.link = link;
    if !same_url {
        current.models.clear();
        current.models_known = false;
    }
}

#[cfg(windows)]
fn pause(stop: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(200);
    let mut left = total;
    while !stop.load(Ordering::Relaxed) && !left.is_zero() {
        let slice = step.min(left);
        std::thread::sleep(slice);
        left = left.saturating_sub(slice);
    }
}

#[cfg(test)]
mod tests {
    use super::herdsman_config;
    use flowy_local_engine::{HerdsmanChatModel, HerdsmanLink};

    #[test]
    fn route_keeps_the_engine_key_context_and_vision() {
        let link = HerdsmanLink {
            base_url: "http://127.0.0.1:18080/v1".into(),
            api_key: "secret".into(),
            models_url: "http://127.0.0.1:18080/api/v1/models".into(),
        };
        let model = HerdsmanChatModel {
            id: "LLaVA".into(),
            context_limit: Some(32768),
            multimodal: true,
        };
        let config = herdsman_config(&link, &model);
        assert_eq!(config.base_url, "http://127.0.0.1:18080/v1");
        assert_eq!(config.model, "LLaVA");
        assert_eq!(config.api_key.as_deref(), Some("secret"));
        assert_eq!(config.context_window, 32768);
        assert_eq!(config.supports_vision, Some(true));
        assert_eq!(config.provider, "local");
    }
}
