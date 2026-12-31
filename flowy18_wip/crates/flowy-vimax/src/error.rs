//! Engine errors. Callers map these onto host notices.

use std::io;

#[derive(Debug, thiserror::Error)]
pub enum VimaxError {
    #[error("not signed in")]
    NotAuthenticated,
    #[error("{0}")]
    InvalidParams(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type VimaxResult<T> = Result<T, VimaxError>;

impl VimaxError {
    #[must_use]
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }
}
