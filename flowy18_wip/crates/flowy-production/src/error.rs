use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("the studio path is not inside the creation directory")]
    Path,
    #[error("that row is missing")]
    Missing,
    #[error("a previous submit has no upstream id and cannot be repeated")]
    UnknownSubmit,
    #[error("the script still has error-level issues")]
    Script,
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}
