//! `web_fetch`: safe page retrieval and content extraction.
//!
//! * [`types`]: statuses, block reasons and extraction results;
//! * [`extract`]: decode, clean and convert a body to Markdown;
//! * [`shell_detect`]: recognise pages that need a JavaScript runtime;
//! * [`robots`]: `robots.txt` lookup and cache;
//! * [`service`]: the hop loop, limits and the result cache;
//! * [`trust`]: which URLs the model may open;
//! * [`envelope`]: the wrapped result the model sees;
//! * [`tool`]: the tool definition.
//!
//! The network side lives in `flowy-net`. See `docs/architecture/web-fetch.md`.

mod cache;
pub mod envelope;
pub mod extract;
pub mod host;
pub mod robots;
pub mod service;
pub mod shell_detect;
pub mod tool;
pub mod trust;
pub mod types;

#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod tests;

pub use envelope::{PageWindow, wrap_fetch, wrap_fetch_disabled};
pub use extract::{
    ExtractInput, ExtractLimits, MAX_DECODED_BYTES, MAX_DEPTH, MAX_ELEMENTS,
    extract_page,
};
pub use robots::{MAX_ROBOTS_HOPS, RobotsChecker, RobotsVerdict};
pub use service::{
    FetchConfig, FetchFailure, FetchOutcome, FetchRequest, FetchService,
    FetchedPage, MAX_HOPS, MAX_REFRESH_DELAY_SECS,
};
pub use shell_detect::{ShellReason, detect_js_shell};
pub use tool::{
    BaseTrust, SharedTrust, TrustContext, WEB_FETCH_TOOL, web_fetch_definition,
};
pub use trust::TrustedUrls;
pub use types::{
    BlockReason, DomStats, ExtractError, ExtractedPage, Extractor, FetchStatus,
    MetaRefresh,
};
