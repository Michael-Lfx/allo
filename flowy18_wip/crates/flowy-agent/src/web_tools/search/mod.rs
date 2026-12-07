//! Search providers behind the unified `web_search` tool.

pub mod exa;
pub mod host;
pub mod parallel;
pub(crate) mod remote_adapter;
pub mod router;
#[cfg(test)]
mod testing;
pub mod you;

pub use exa::{EXA_ENDPOINT, ExaProvider};
pub use host::RemoteToolHost;
pub use parallel::{PARALLEL_ENDPOINT, ParallelProvider};
pub use router::{RoutedOutcome, SearchAttempt, SearchRouter};
pub use you::{YOU_ENDPOINT, YouProvider};
