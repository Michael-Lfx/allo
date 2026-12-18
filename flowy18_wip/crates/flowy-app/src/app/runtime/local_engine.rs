//! Developer-only on-device LLM engine (Strata, Gufo, …) lifecycle.
//!
//! Launches the configured engine, waits for its OpenAI-compatible server off
//! the UI thread, and hands the host an [`LlmConfig`] for the agent route. The
//! engine process is stopped when the runtime switches away, is dropped, or
//! the app quits.

use std::path::{Path, PathBuf};
use std::time::Duration;

use flowy_agent::{LlmConfig, Model};
use flowy_local_engine::{
    LocalEngineError, LocalEngineProcess, LocalEngineSettings,
};
use flowy_studio::TierView;
use gpui::{Context, EventEmitter, Task};

use super::background_worker;

/// Enables the developer surface in release builds.
const DEV_ENV: &str = "FLOWY_DEV_LOCAL_ENGINE";
const LOG_FILE: &str = "local-engine.log";
/// Mixture-of-experts checkpoints with SSD-offloaded experts can take many
/// minutes to map.
const READY_TIMEOUT: Duration = Duration::from_mins(30);

/// Whether the local-engine menu row and settings page are shown.
pub(in crate::app) fn dev_surface_enabled() -> bool {
    cfg!(debug_assertions)
        || std::env::var(DEV_ENV).is_ok_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

/// Developer tier row appended after the cloud tiers.
pub(in crate::app) const fn dev_tier_view(selected: bool) -> TierView {
    TierView {
        tier: Model::Local,
        pro_badge: false,
        locked: false,
        unavailable: false,
        selected,
        local_model: None,
        title: None,
        subtitle: None,
    }
}

#[derive(Clone, Debug)]
pub(in crate::app) enum LocalEngineEvent {
    Ready(LlmConfig),
    Failed(&'static str),
}

pub(in crate::app) struct LocalEngineRuntime {
    log_path: PathBuf,
    process: Option<LocalEngineProcess>,
    route: Option<LlmConfig>,
    generation: u64,
    probe_task: Option<Task<()>>,
}

impl EventEmitter<LocalEngineEvent> for LocalEngineRuntime {}

impl LocalEngineRuntime {
    pub(in crate::app) fn new(store_root: &Path) -> Self {
        Self {
            log_path: store_root.join(LOG_FILE),
            process: None,
            route: None,
            generation: 0,
            probe_task: None,
        }
    }

    pub(in crate::app) const fn ready_route(&self) -> Option<&LlmConfig> {
        self.route.as_ref()
    }

    #[cfg(test)]
    pub(in crate::app) fn set_ready_route_for_test(
        &mut self,
        route: Option<LlmConfig>,
    ) {
        self.route = route;
    }

    pub(in crate::app) const fn is_starting(&self) -> bool {
        self.process.is_some() && self.route.is_none()
    }

    /// Starts the engine unless it is already starting; an engine that is
    /// already serving re-emits [`LocalEngineEvent::Ready`].
    ///
    /// # Errors
    /// The notice key to show when the engine cannot be launched.
    pub(in crate::app) fn start(
        &mut self,
        settings: &LocalEngineSettings,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), &'static str> {
        if let Some(route) = &self.route {
            cx.emit(LocalEngineEvent::Ready(route.clone()));
            return Ok(());
        }
        if self.is_starting() {
            return Ok(());
        }
        let process = LocalEngineProcess::spawn(settings, &self.log_path)
            .map_err(|error| {
                log_failure(&error);
                notice_key(&error)
            })?;
        let probe = process.readiness_probe();
        let base_url = process.base_url();
        let api_key = process.api_key().to_owned();
        self.process = Some(process);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let task = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-local-llm",
            move || probe.wait_until_ready(READY_TIMEOUT),
            |failure| Err(LocalEngineError::Probe(failure.to_string())),
            move |rt, outcome, cx| {
                if rt.generation != generation {
                    return;
                }
                rt.probe_task = None;
                match outcome {
                    Ok(model) => {
                        let route = LlmConfig::for_local_engine(
                            base_url, api_key, model,
                        );
                        rt.route = Some(route.clone());
                        cx.emit(LocalEngineEvent::Ready(route));
                    }
                    Err(error) => {
                        log_failure(&error);
                        rt.stop();
                        cx.emit(LocalEngineEvent::Failed(notice_key(&error)));
                    }
                }
            },
        );
        if self.generation == generation && self.process.is_some() {
            self.probe_task = task;
        }
        Ok(())
    }

    /// Stops the engine (if any) and cancels a pending readiness wait.
    pub(in crate::app) fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.probe_task = None;
        self.route = None;
        self.process = None;
    }
}

const fn notice_key(error: &LocalEngineError) -> &'static str {
    if error.is_configuration() {
        "notice.local_engine_not_configured"
    } else {
        "notice.local_engine_failed"
    }
}

fn log_failure(error: &LocalEngineError) {
    tracing::warn!(
        target: "flowy.local_engine",
        error = %error,
        "local engine unavailable"
    );
}

#[cfg(test)]
mod tests {
    use super::{LocalEngineRuntime, dev_surface_enabled, dev_tier_view};
    use flowy_agent::Model;
    use flowy_local_engine::LocalEngineSettings;
    use gpui::{AppContext, TestAppContext};

    #[test]
    fn dev_surface_and_row_are_available_in_debug_builds() {
        assert!(dev_surface_enabled());
        let row = dev_tier_view(true);
        assert_eq!(row.tier, Model::Local);
        assert!(row.selected && !row.locked && !row.unavailable);
    }

    #[gpui::test]
    fn missing_executable_is_reported_without_starting(
        cx: &mut TestAppContext,
    ) {
        let root = std::env::temp_dir();
        let runtime = cx.new(|_| LocalEngineRuntime::new(&root));
        let settings = LocalEngineSettings {
            executable: "/nonexistent/flowy/strata".into(),
            model: "m".into(),
            ..LocalEngineSettings::default()
        };
        let result = runtime.update(cx, |rt, cx| rt.start(&settings, cx));
        assert_eq!(result, Err("notice.local_engine_not_configured"));
        runtime.read_with(cx, |rt, _| {
            assert!(!rt.is_starting());
            assert!(rt.ready_route().is_none());
        });
    }
}
