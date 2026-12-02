//! Built-in web tools (`web_search`, and later `web_fetch`).
//!
//! The model only ever sees the unified tool surface. Provider selection,
//! parsing, deadlines and fallbacks stay inside Rust. See
//! `docs/architecture/web-tools.md`.
//!
//! Everything that comes back from the network is untrusted data: it is
//! cleaned, length-limited and wrapped by [`untrusted`] before it can reach
//! the model, and it must never be written to logs.

pub mod fetch;
pub mod search;
pub mod tool;
pub mod types;
pub mod untrusted;

pub use search::{
    PARALLEL_ENDPOINT, ParallelProvider, RemoteToolHost, SearchRouter,
};
pub use tool::{
    WEB_SEARCH_TOOL, default_search_router, web_search_definition,
    web_search_definition_with_trust,
};
pub use types::{
    DEFAULT_MAX_RESULTS, HARD_MAX_RESULTS, MAX_QUERY_CHARS, ProviderError,
    ProviderOutcome, SearchProvider, SearchRequest, SearchResult,
};
pub use untrusted::{UNTRUSTED_NOTICE, wrap_disabled, wrap_outcome};
