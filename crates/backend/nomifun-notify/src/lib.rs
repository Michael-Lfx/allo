//! OS / host system notifications.
//!
//! Dependency direction mirrors `nomifun-webhook`: the completion bridge depends
//! on `nomifun-requirement` (for `CompletionNotifier`); requirement does not
//! depend on this crate. Desktop hosts attach a platform notifier through
//! [`SystemNotifierSlot`] after the Tauri `AppHandle` exists.
//!
//! ## Features
//!
//! * `runtime` (default) — [`SystemCompletionNotifier`], the
//!   `nomifun_requirement::CompletionNotifier` adapter. Without it the crate
//!   keeps the requirement-independent surface ([`SystemNotifierSlot`],
//!   [`SystemTaskNotifier`], [`LogNotifier`]) and never links
//!   `nomifun-requirement` — that is what keeps the `store-core` profile free of
//!   the requirement graph (doc `53` §6.4).

#[cfg(feature = "runtime")]
mod completion;
mod log_notifier;
mod slot;
mod types;

#[cfg(feature = "runtime")]
pub use completion::SystemCompletionNotifier;
pub use log_notifier::LogNotifier;
pub use slot::SystemNotifierSlot;
pub use types::{NotificationStatus, NotifyError, SystemNotification, SystemTaskNotifier};