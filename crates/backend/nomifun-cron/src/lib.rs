//! Scheduled job engine: cron scheduler, executor, and lifecycle event emitter.
//!
//! ## Features
//!
//! * `runtime` (default) — agent-turn execution: the executor, `CronService`,
//!   HTTP routes, lifecycle events and the sink that talks to the AI agent
//!   engine and the conversation service. This is what every agent-hosting
//!   build uses.
//!
//! Without it the crate still compiles and keeps the scheduling primitives
//! (`scheduler`, `types`, `prompt`, `skill_file`, `error`), but the execution
//! modules are **compiled out** — there is no `CronService` to run a job and no
//! route to mount. That is deliberate: a host that runs no agent must not link
//! `nomifun-ai-agent` / `nomifun-conversation` through cron (doc `53` §6.4).
mod artifacts;
pub mod busy_guard;
pub mod error;
#[cfg(feature = "runtime")]
pub mod events;
#[cfg(feature = "runtime")]
pub mod executor;
pub mod prompt;
#[cfg(feature = "runtime")]
pub mod routes;
pub mod scheduler;
#[cfg(feature = "runtime")]
pub mod service;
#[cfg(feature = "runtime")]
pub mod sink;
pub mod skill_file;
pub mod skill_suggest;
#[cfg(feature = "runtime")]
pub mod state;
pub mod types;

#[cfg(feature = "runtime")]
pub use events::CronEventEmitter;
#[cfg(feature = "runtime")]
pub use routes::cron_routes;
#[cfg(feature = "runtime")]
pub use state::CronRouterState;
