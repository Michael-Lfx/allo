//! Webhook management + AutoWork completion notifications.
//!
//! - CRUD over reusable outbound webhooks (v1: Lark/飞书 custom bots) and per-tag
//!   settings (bound webhook + description) layered over the implicit tags.
//! - With the `runtime` feature (default), `CompletionNotifierImpl` implements
//!   `nomifun_requirement::CompletionNotifier` so a requirement reaching a
//!   terminal state notifies its tag's bound webhook.
//!
//! ## Features
//!
//! * `runtime` (default) — the completion bridge. Without it the crate keeps
//!   the requirement-independent CRUD surface ([`WebhookService`],
//!   [`WebhookRouterState`], [`webhook_routes`], [`DefaultWebhookSender`]) and
//!   never links `nomifun-requirement`, which is what keeps the `store-core`
//!   profile free of the requirement graph (doc `53` §6.4).

pub mod error;
#[cfg(feature = "runtime")]
pub mod notifier;
pub mod routes;
pub mod sender;
pub mod service;
pub mod state;

pub use error::WebhookError;
#[cfg(feature = "runtime")]
pub use notifier::CompletionNotifierImpl;
pub use routes::webhook_routes;
pub use sender::{DefaultWebhookSender, WebhookSender};
pub use service::WebhookService;
pub use state::WebhookRouterState;