//! Local OpenAI-compatible inference engines (Strata, Gufo for AMD, …)
//! launched as child processes so turns can run on the edge device.
//!
//! Owns launch settings, argv template expansion, process lifetime, and the
//! loopback readiness probe. Not responsible for UI state, tier selection, or
//! persistence (`flowy-app` owns those).

mod herdsman;
mod launch;
mod process;

use std::path::PathBuf;
use std::time::Duration;

pub use herdsman::{
    HerdsmanChatModel, HerdsmanLink, InvalidStatusPayload, StatusFrame,
    running_chat_models, status_pipe_path, take_status_frame,
};
pub use launch::{
    DEFAULT_LAUNCH_ARGS, LocalEngineCommand, LocalEngineSettings,
    default_executable,
};
pub use process::{LocalEngineProcess, ReadinessProbe};

/// Why a local engine could not be started or reached.
#[derive(Debug, thiserror::Error)]
pub enum LocalEngineError {
    #[error("local engine executable not found: {}", .0.display())]
    MissingExecutable(PathBuf),
    #[error("local engine model is not set")]
    MissingModel,
    #[error("failed to start local engine: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("local engine exited before it became ready ({0})")]
    Exited(String),
    #[error("local engine did not become ready within {0:?}")]
    Timeout(Duration),
    #[error("local engine was stopped before it became ready")]
    Stopped,
    #[error("local engine readiness probe failed: {0}")]
    Probe(String),
}

impl LocalEngineError {
    /// Settings are incomplete; the user must fix them before retrying.
    #[must_use]
    pub const fn is_configuration(&self) -> bool {
        matches!(self, Self::MissingExecutable(_) | Self::MissingModel)
    }
}
